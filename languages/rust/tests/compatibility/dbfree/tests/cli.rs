//! The adapter's command line: one JSON envelope per command on stdout, and
//! the contract's exit status.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use parallax_case_runner::case::Case;
use parallax_case_runner::observations::Observations;
use parallax_conformance::{Answer, command_line};
use parallax_yaml_json::{Integer, JsonValue, Mapping};

const CLAIMED: &str = "core/compatibility/cases/m-metamodel-011-rejected-primary-key-missing.yaml";
const UNCLAIMED: &str = "core/compatibility/cases/m-predicate-write-047-rejected-predicate-amend-of-a-versioned-target.yaml";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../..")
}

fn invoke(arguments: &[&str]) -> Answer {
    let arguments: Vec<OsString> = arguments
        .iter()
        .map(|argument| match argument.strip_prefix("core/") {
            Some(_) => root().join(argument).into_os_string(),
            None => (*argument).into(),
        })
        .collect();
    command_line(&root(), &arguments, None)
}

fn envelope(answer: &Answer) -> Mapping {
    assert!(answer.stderr.is_empty(), "{}", answer.stderr);
    match parallax_yaml_json::parse_json(&answer.stdout).unwrap() {
        JsonValue::Mapping(envelope) => envelope,
        other => panic!("an envelope is an object, found {other:?}"),
    }
}

fn text<'a>(mapping: &'a Mapping, key: &str) -> &'a str {
    match mapping.get(key) {
        Some(JsonValue::String(text)) => text,
        other => panic!("{key} is a string, found {other:?}"),
    }
}

fn object<'a>(mapping: &'a Mapping, key: &str) -> &'a Mapping {
    match mapping.get(key) {
        Some(JsonValue::Mapping(object)) => object,
        other => panic!("{key} is an object, found {other:?}"),
    }
}

fn texts<'a>(mapping: &'a Mapping, key: &str) -> Vec<&'a str> {
    match mapping.get(key) {
        Some(JsonValue::Sequence(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(text) => text.as_str(),
                other => panic!("{key} holds strings, found {other:?}"),
            })
            .collect(),
        other => panic!("{key} is a list, found {other:?}"),
    }
}

/// The code of the envelope's first diagnostic.
fn diagnostic(envelope: &Mapping) -> &str {
    match envelope.get("diagnostics") {
        Some(JsonValue::Sequence(diagnostics)) => match diagnostics.first() {
            Some(JsonValue::Mapping(first)) => {
                assert_ne!(text(first, "message"), "");
                text(first, "code")
            }
            other => panic!("a diagnostic is an object, found {other:?}"),
        },
        other => panic!("diagnostics is a list, found {other:?}"),
    }
}

fn common(envelope: &Mapping, command: &str, status: &str) {
    assert_eq!(text(envelope, "schemaVersion"), "1");
    assert_eq!(text(envelope, "command"), command);
    assert_eq!(text(envelope, "status"), status);
    let adapter = object(envelope, "adapter");
    assert_eq!(text(adapter, "language"), "rust");
    assert_eq!(text(adapter, "name"), "parallax-conformance");
}

#[test]
fn describe_reports_the_effective_claim() {
    let answer = invoke(&["describe"]);
    let described = envelope(&answer);

    assert_eq!(answer.exit_code, 0);
    common(&described, "describe", "ok");
    let capabilities = object(&described, "capabilities");
    assert_eq!(
        texts(capabilities, "modules"),
        [
            "m-api-conformance",
            "m-auto-retry",
            "m-case-format",
            "m-concurrency",
            "m-conformance-adapter",
            "m-core",
            "m-database-binding",
            "m-db-error",
            "m-read-planning",
            "m-descriptor",
            "m-dialect",
            "m-document-codec",
            "m-edit",
            "m-execution",
            "m-execution-authority",
            "m-execution-lifecycle",
            "m-inheritance",
            "m-metamodel",
            "m-model-formation",
            "m-navigate",
            "m-object-query",
            "m-pk-gen",
            "m-predicate",
            "m-read-delivery",
            "m-relationship",
            "m-snapshot-read",
            "m-sql",
            "m-storage-layout",
            "m-temporal-read",
            "m-temporal-write",
            "m-unit-work",
            "m-value-object",
            "m-wire",
            "m-write-payload",
            "m-planned-step",
        ]
    );
    assert_eq!(texts(capabilities, "dialects"), ["postgres"]);
    assert_eq!(
        texts(capabilities, "commands"),
        ["describe", "compile", "run"]
    );
    assert!(texts(capabilities, "caseShapes").contains(&"rejected"));
    let case_tags = object(capabilities, "caseTags");
    assert_eq!(texts(case_tags, "include"), ["slice-snapshot-1"]);
    assert_eq!(case_tags.get("exclude"), None);
    assert_eq!(text(capabilities, "provisioning"), "self-managed");
}

#[test]
fn run_answers_a_claimed_rejected_model_with_its_rule_and_no_database_call() {
    let answer = invoke(&["run", "--case", CLAIMED, "--profile", "pg-full"]);
    let run = envelope(&answer);

    assert_eq!(answer.exit_code, 0);
    common(&run, "run", "ok");
    assert_eq!(text(&run, "case"), CLAIMED);
    assert_eq!(text(&run, "profile"), "pg-full");
    assert_eq!(text(&run, "dialect"), "postgres");
    assert_eq!(text(&run, "caseShape"), "rejected");
    assert_eq!(run.get("emissions"), Some(&JsonValue::Sequence(Vec::new())));
    let observations = object(&run, "observations");
    assert_eq!(
        text(observations, "rejectedRule"),
        "metamodel-primary-key-missing"
    );
    assert_eq!(
        observations.get("databaseCalls"),
        Some(&JsonValue::Integer(Integer::from(0)))
    );
}

#[test]
fn a_model_refusal_grades_exactly_the_ordered_issues_and_related_locations() {
    let path =
        "core/compatibility/cases/m-pk-gen-027-subtype-sequence-redeclares-the-family-key.yaml";
    let answer = invoke(&["run", "--case", path, "--profile", "pg-full"]);
    let run = envelope(&answer);
    assert_eq!(answer.exit_code, 0);
    common(&run, "run", "ok");

    let case = Case::read(&root().canonicalize().unwrap(), &root().join(path)).unwrap();
    let agrees = |envelope: &JsonValue| case.grade(&Observations::read(envelope).unwrap()).is_ok();
    assert!(agrees(&JsonValue::Mapping(run)));

    let reports = |issues: &str| {
        parallax_yaml_json::parse_yaml(&format!(
            "emissions: []\nobservations: {{databaseCalls: 0, rejectedIssues: [{issues}]}}"
        ))
        .unwrap()
    };
    let family = |related: &str| {
        format!(
            "{{location: {{entity: billing.Refund}}, code: inheritance-primary-key-multiple, related: [{related}]}}"
        )
    };
    let inherited = "{attribute: billing.Payment.id}";
    let local = "{attribute: billing.Refund.refundId}";
    let first = family(&format!("{inherited}, {local}"));
    let second =
        format!("{{code: pk-gen-key-sequence-subtype-override, location: {local}, related: []}}");
    assert!(agrees(&reports(&format!("{first}, {second}"))));
    for wrong in [
        first.clone(),
        format!("{first}, {second}, {second}"),
        format!("{second}, {first}"),
        format!("{}, {second}", family(inherited)),
        format!(
            "{}, {second}",
            family(&format!("{inherited}, {local}, {local}"))
        ),
        format!(
            "{}, {second}",
            family(&format!("{inherited}, {{attribute: Other.id}}"))
        ),
        format!("{}, {second}", family(&format!("{local}, {inherited}"))),
    ] {
        assert!(!agrees(&reports(&wrong)), "{wrong}");
    }
}

#[test]
fn compile_answers_a_claimed_rejected_case_run_only() {
    let answer = invoke(&["compile", "--dialect", "postgres", "--case", CLAIMED]);
    let compiled = envelope(&answer);

    assert_eq!(answer.exit_code, 11);
    common(&compiled, "compile", "run-only");
    assert_eq!(text(&compiled, "case"), CLAIMED);
    assert_eq!(text(&compiled, "dialect"), "postgres");
    assert_eq!(text(&compiled, "caseShape"), "rejected");
    assert!(compiled.get("profile").is_none());
    assert_eq!(diagnostic(&compiled), "compile-run-only");
}

#[test]
fn a_case_of_the_api_lane_is_compiled_by_its_declaration_and_never_run() {
    let declared = "core/compatibility/cases/m-execution-001-an-invocation-naming-no-option-resolves-every-root-default.yaml";
    let undeclared =
        "core/compatibility/cases/m-concurrency-046-locking-txn-object-find-locks.yaml";
    let compiled = |case| invoke(&["compile", "--dialect", "postgres", "--case", case]);

    let answer = compiled(declared);
    let run_only = envelope(&answer);
    assert_eq!(answer.exit_code, 11);
    common(&run_only, "compile", "run-only");
    assert_eq!(text(&run_only, "case"), declared);
    assert_eq!(text(&run_only, "dialect"), "postgres");
    assert_eq!(text(&run_only, "caseShape"), "boundary");
    assert_eq!(diagnostic(&run_only), "compile-run-only");

    let run = |case| invoke(&["run", "--case", case, "--profile", "pg-full"]);
    for (answer, command, code) in [
        (compiled(undeclared), "compile", "compile-failed"),
        (run(undeclared), "run", "run-failed"),
        (run(declared), "run", "run-failed"),
    ] {
        let refused = envelope(&answer);
        assert_eq!(answer.exit_code, 1);
        common(&refused, command, "error");
        assert_eq!(diagnostic(&refused), code);
        assert!(answer.stdout.contains("API Conformance Suite"));
    }
}

#[test]
fn an_unclaimed_case_command_is_unsupported_and_names_the_first_failed_filter() {
    for (arguments, command, code) in [
        (
            ["run", "--case", UNCLAIMED, "--profile", "pg-full"],
            "run",
            "unsupported-module",
        ),
        (
            ["compile", "--case", CLAIMED, "--dialect", "mariadb"],
            "compile",
            "unsupported-dialect",
        ),
        (
            ["run", "--case", CLAIMED, "--profile", "maria-full"],
            "run",
            "unsupported-profile",
        ),
    ] {
        let answer = invoke(&arguments);
        let unsupported = envelope(&answer);

        assert_eq!(answer.exit_code, 10, "{arguments:?}");
        common(&unsupported, command, "unsupported");
        assert_eq!(diagnostic(&unsupported), code, "{arguments:?}");
    }
}

#[test]
fn an_unreadable_case_is_an_error_envelope_with_the_usage_status() {
    let answer = invoke(&[
        "run",
        "--case",
        "core/no-such-case.yaml",
        "--profile",
        "pg-full",
    ]);
    let failed = envelope(&answer);

    assert_eq!(answer.exit_code, 2);
    common(&failed, "run", "error");
    assert_eq!(diagnostic(&failed), "unreadable-case");
}

#[test]
fn a_malformed_command_line_prints_the_usage_and_no_envelope() {
    for arguments in [
        &[][..],
        &["status"],
        &["describe", "--case", CLAIMED],
        &["run", "--case", CLAIMED],
        &["run", "--case", CLAIMED, "--case", CLAIMED],
        &["compile", "--case", CLAIMED, "--profile", "pg-full"],
        &["compile", "--case", CLAIMED, "--dialect"],
        &["compile", "--case", CLAIMED, "--dialect", "--case"],
        &["run", "--case", CLAIMED, "--profile", "--case"],
        &["run", "--profile", "pg-full", "--case", "--profile"],
    ] {
        let answer = invoke(arguments);

        assert_eq!(answer.exit_code, 2, "{arguments:?}");
        assert!(answer.stdout.is_empty(), "{arguments:?}");
        assert!(answer.stderr.starts_with("usage: "), "{arguments:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_non_utf8_argument_is_a_malformed_command_line() {
    use std::os::unix::ffi::OsStringExt;

    let answer = command_line(
        &root(),
        &[
            "run".into(),
            "--case".into(),
            OsString::from_vec(b"case-\xff.yaml".to_vec()),
            "--profile".into(),
            "pg-full".into(),
        ],
        None,
    );

    assert_eq!(answer.exit_code, 2);
    assert_eq!(answer.stdout, "");
    assert!(answer.stderr.starts_with("usage: "));
}

#[test]
fn an_adapter_without_its_binding_page_fails_every_command() {
    let answer = command_line(&root().join("core"), &["describe".into()], None);
    let failed = envelope(&answer);

    assert_eq!(answer.exit_code, 1);
    common(&failed, "describe", "error");
    assert_eq!(diagnostic(&failed), "adapter-failed");
}
