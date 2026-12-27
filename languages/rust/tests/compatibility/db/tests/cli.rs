//! The adapter's command line where no database can be made for a run.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use parallax_conformance::command_line;
use parallax_fixture_db::provisioner;
use parallax_yaml_json::{JsonValue, Mapping, parse_json};

/// Set in the process that answers the command, which prints it around the exit
/// status and the envelope.
const ANSWERS: &str = "PARALLAX_CLI_ANSWERS";

/// Prints what the command line answers a run of a claimed case.
fn answer() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../..");
    let case = "core/compatibility/cases/m-predicate-001-find-all.yaml";
    let arguments = [
        OsString::from("run"),
        "--case".into(),
        root.join(case).into(),
        "--profile".into(),
        "pg-full".into(),
    ];
    let answer = command_line(&root, &arguments, Some(provisioner()));
    let (exit_code, stdout) = (answer.exit_code, answer.stdout);
    print!("{ANSWERS}{exit_code}{ANSWERS}{stdout}{ANSWERS}");
}

/// A process of its own keeps no record of a server and finds no `docker` to
/// start one with.
#[test]
fn a_run_no_server_can_be_started_for_is_answered_with_one_error_envelope() {
    if env::var_os(ANSWERS).is_some() {
        return answer();
    }
    let empty = env::temp_dir().join(format!("parallax-cli-{}", std::process::id()));
    fs::create_dir_all(&empty).unwrap();
    let run = Command::new(env::current_exe().unwrap())
        .args([
            "a_run_no_server_can_be_started_for_is_answered_with_one_error_envelope",
            "--exact",
            "--nocapture",
        ])
        .env(ANSWERS, "1")
        .env("PATH", &empty)
        .env("TMPDIR", &empty)
        .output()
        .unwrap();
    fs::remove_dir_all(&empty).unwrap();
    let output = String::from_utf8_lossy(&run.stdout);
    let errors = String::from_utf8_lossy(&run.stderr);
    let parts: Vec<_> = output.split(ANSWERS).collect();
    let [_, exit_code, envelope, _] = parts[..] else {
        panic!("the command is answered once:\n{output}\n{errors}");
    };
    let JsonValue::Mapping(envelope) = parse_json(envelope).unwrap() else {
        panic!("an envelope is an object: {envelope}");
    };
    let text = |mapping: &Mapping, key: &str| match mapping.get(key) {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("{key} is a string, found {other:?}"),
    };
    assert_eq!(exit_code, "1");
    assert_eq!(text(&envelope, "command"), "run");
    assert_eq!(text(&envelope, "status"), "error");
    let Some(JsonValue::Sequence(diagnostics)) = envelope.get("diagnostics") else {
        panic!("an error states its diagnostics: {envelope:?}");
    };
    let [JsonValue::Mapping(diagnostic)] = &diagnostics[..] else {
        panic!("the error has one diagnostic: {diagnostics:?}");
    };
    assert_eq!(text(diagnostic, "code"), "run-failed");
    let message = text(diagnostic, "message");
    assert!(message.starts_with("docker failed"), "{message}");
}
