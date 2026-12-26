//! The run sweep grades claimed cases against the pinned server. It checks
//! dispatch alone for API cases and replays choreographies on two sessions.
//! The case runner compares what an envelope observes with the case; the sweep
//! itself holds the statements it emits to the goldens.

#[path = "../../claim.rs"]
mod claim;
#[path = "../../goldens.rs"]
mod goldens;
#[path = "../../shards.rs"]
mod shards;

use std::fs;
use std::path::{Path, PathBuf};

use goldens::{Read, emitted, get, root, sequence, stated, text};
use parallax_case_runner::api_calls::ApiCalls;
use parallax_case_runner::case::Case;
use parallax_case_runner::grade::{comparable_binds, fetches_children};
use parallax_case_runner::observations::Observations;
use parallax_conformance::Adapter;
use parallax_fixture_db::provisioner;
use parallax_yaml_json::{Integer, JsonValue, parse_json, parse_yaml};

/// `statements` with each one's binds as a comparison reads them. Only the
/// child levels of a read gather unordered keys, and each page of a stream
/// starts another root under the same pointer.
fn compared(statements: Vec<Read>) -> Vec<Read> {
    let mut previous: Option<String> = None;
    statements
        .into_iter()
        .map(|(pointer, purpose, sql, binds)| {
            let children = pointer.ends_with("objectQuery")
                && previous.as_ref() == Some(&pointer)
                && fetches_children(&sql);
            previous = Some(pointer.clone());
            let binds = comparable_binds(sequence(Some(&binds)), children);
            (pointer, purpose, sql, JsonValue::Sequence(binds))
        })
        .collect()
}

/// Every disagreement between the case at `path`, whose document is
/// `authored`, and an envelope that ran it.
fn disagreements(
    root: &Path,
    path: &Path,
    authored: &JsonValue,
    envelope: &JsonValue,
) -> Vec<String> {
    let then = get(authored, "then").cloned().unwrap_or(JsonValue::Null);
    let emitted = compared(emitted(envelope));
    let stated = compared(stated(authored, &then));
    let statements =
        (emitted != stated).then(|| format!("statements: emitted {emitted:?}, stated {stated:?}"));
    let case = Case::read(root, path).unwrap();
    case.resolve_oracle().unwrap();
    let graded = match Observations::read(envelope) {
        Ok(observations) => case
            .grade(&observations)
            .err()
            .map(|found| found.to_string()),
        Err(unread) => Some(unread),
    };
    statements.into_iter().chain(graded).collect()
}

fn cases_starting_with(prefixes: &[&str]) -> impl Iterator<Item = PathBuf> {
    claim::cases(&root()).into_iter().filter(move |path| {
        let name = path.file_name().unwrap().to_string_lossy();
        prefixes.iter().any(|prefix| name.starts_with(prefix))
    })
}

/// One test for each shard, which together run every claimed case.
macro_rules! every_claimed_case_runs_as_it_states {
    ($($shard:ident: [$($prefix:literal),+ $(,)?],)+) => {
        mod every_claimed_case_runs_as_it_states {
            $(
                #[test]
                fn $shard() {
                    super::check_claimed_runs(&[$($prefix),+]);
                }
            )+
        }
    };
}
shards::with_shards!(every_claimed_case_runs_as_it_states);

#[test]
fn each_write_sequence_entry_takes_keys_only_from_blocks_it_reserved() {
    check_claimed_runs(&["m-pk-gen-026-"]);
}

fn check_claimed_runs(prefixes: &[&str]) {
    let root = root();
    let adapter = Adapter::load(&root)
        .unwrap()
        .with_provisioner(provisioner());
    let capabilities = claim::capabilities(&adapter);
    let mut graded = 0;
    let failures: Vec<String> = cases_starting_with(prefixes)
        .filter_map(|path| {
            let case = parse_yaml(&fs::read_to_string(&path).unwrap()).unwrap();
            claim::claims(&capabilities, "run", "postgres", &case).then_some((path, case))
        })
        .filter_map(|(path, case)| {
            let path = &path;
            graded += 1;
            let envelope = parse_json(&adapter.run(path, "pg-full").unwrap().to_json()).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let on_api_lane = text(get(&case, "lane")) == "api-conformance";
            let choreographed = get(&case, "when")
                .and_then(|when| get(when, "concurrency"))
                .is_some();
            let dispatched = |lane| goldens::dispatched(&envelope, "run", lane);
            match (text(get(&envelope, "status")), on_api_lane, choreographed) {
                ("error", true, _) if dispatched("api-conformance") => None,
                ("error", false, true) if dispatched("when.concurrency") => {
                    let replayed =
                        parse_json(&adapter.replay(path, "pg-full").unwrap().to_json()).unwrap();
                    let found = match text(get(&replayed, "status")) {
                        "ok" => disagreements(&root, path, &case, &replayed),
                        status => vec![format!(
                            "replay {status} {:?}",
                            sequence(get(&replayed, "diagnostics"))
                                .first()
                                .and_then(|diagnostic| get(diagnostic, "message"))
                        )],
                    };
                    (!found.is_empty()).then(|| format!("{name}: {}", found.join("; ")))
                }
                ("ok", false, false) => {
                    let found = disagreements(&root, path, &case, &envelope);
                    (!found.is_empty()).then(|| format!("{name}: {}", found.join("; ")))
                }
                (status, ..) => Some(format!(
                    "{name}: {status} {:?}",
                    sequence(get(&envelope, "diagnostics"))
                        .first()
                        .and_then(|diagnostic| get(diagnostic, "message"))
                )),
            }
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} cases disagree:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(graded > 0, "the claim selects a case");
}

#[tokio::test]
async fn a_case_is_performed_on_a_runtime_its_caller_runs() {
    let root = root();
    for prefix in ["m-unit-work-029-", "m-db-error-001-", "m-concurrency-034-"] {
        let case = Case::read(&root, &cases_starting_with(&[prefix]).next().unwrap()).unwrap();
        let set_up = case.set_up(&provisioner()).await.unwrap();
        let observed = set_up.perform(&ApiCalls::wire()).await;
        let observed = observed.unwrap_or_else(|failure| panic!("{prefix}: {failure}"));
        assert_eq!(case.grade(&observed), Ok(()), "{prefix}");
    }
}

/// What `case` answers when run from a corpus of its own, holding the claim,
/// the default binding and `files`, each a path under `core/compatibility` and
/// its text.
fn run_from_scratch(name: &str, files: &[(&str, &str)], case: &str) -> JsonValue {
    let scratch = std::env::temp_dir().join(format!(
        "parallax-compatibility-{name}-{}",
        std::process::id()
    ));
    let claim_and_binding = [
        "core/spec/slices.md",
        "languages/rust/spec/rust.md",
        "core/compatibility/bindings/default.yaml",
    ]
    .map(|path| {
        let text = fs::read_to_string(root().join(path)).unwrap();
        (path.to_owned(), text)
    });
    let corpus = |path: &str| format!("core/compatibility/{path}");
    let case_path = corpus(&format!("cases/{name}.yaml"));
    let files = files
        .iter()
        .map(|(path, text)| (corpus(path), (*text).to_owned()))
        .chain([(case_path.clone(), case.to_owned())]);
    for (path, text) in claim_and_binding.into_iter().chain(files) {
        let path = scratch.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let adapter = Adapter::load(&scratch)
        .unwrap()
        .with_provisioner(provisioner());
    let envelope = adapter.run(&scratch.join(case_path), "pg-full").unwrap();
    parse_json(&envelope.to_json()).unwrap()
}

#[test]
fn a_milestone_set_read_refuses_an_invalid_root_that_decoded_no_milestone() {
    let files = [
        (
            "models/provisioning.yaml",
            "entity:
  name: Logbook
  namespace: parallax.compatibility
  table: logbook
  attributes:
    - { name: id, type: int64, primaryKey: true }
    - { name: inZ, column: in_z, type: timestamp, nullable: true }
    - { name: outZ, column: out_z, type: timestamp }
",
        ),
        (
            "fixtures/provisioning.yaml",
            "parallax.compatibility.Logbook:
  - { id: 1, inZ: null, outZ: '2024-02-01T00:00:00.000000Z' }
",
        ),
        (
            "models/reader.yaml",
            "entity:
  name: Logbook
  namespace: parallax.compatibility
  table: logbook
  temporality: transaction-time
  attributes:
    - { name: id, type: int64, primaryKey: true }
",
        ),
    ];
    let case = "model: models/reader.yaml
tags: [m-read-delivery, slice-snapshot-1]
shape: read
given:
  provisioningModel: models/provisioning.yaml
when:
  objectQuery:
    target: parallax.compatibility.Logbook
    predicate: { \"true\": {} }
    temporal: { transaction-time: { history: {} } }
then:
  graphs: []
";
    let envelope = run_from_scratch("unpinned", &files, case);
    let message = text(
        sequence(get(&envelope, "diagnostics"))
            .first()
            .and_then(|diagnostic| get(diagnostic, "message")),
    );
    assert_eq!(text(get(&envelope, "status")), "error", "{envelope:?}");
    assert!(message.contains("decoded no milestone"), "{message}");
}

/// A Locking unit observing every head at March, then amending what
/// `CORRECTIONS` names before each of its finds.
const SETTLED_COVERAGE: &str = "model: models/shared-coverage-layout-twin-columns.yaml
tags: [m-unit-work, m-temporal-write, slice-snapshot-1]
shape: scenario
compileEligibility: { mode: run-only, reason: query-result-dependent }
given: { fixtures: true }
when:
  uow: { concurrency: locking }
  scenario:
    - uow: correct
      objectQuery: &spans
        target: parallax.compatibility.CoverageSpan
        predicate: { lessThan: { path: parallax.compatibility.CoverageSpan.id, value: 3 } }
        temporal: { transaction-time: { asOf: latest }, valid-time: { asOf: '2024-03-01T00:00:00.000000Z' } }
    - uow: correct
      objectQuery: &ledgers
        target: parallax.compatibility.CoverageLedger
        predicate: { eq: { path: parallax.compatibility.CoverageLedger.id, value: 1 } }
        temporal: { transaction-time: { asOf: latest }, valid-time: { asOf: '2024-03-01T00:00:00.000000Z' } }
    - uow: correct
      write:
        - { mutation: amend, 'on': 0, entity: parallax.compatibility.CoverageSpan, row: { id: 2, label: b }, validFrom: '2024-03-01T00:00:00.000000Z', at: '2024-10-01T00:00:00.000000Z' }
    - uow: correct
      objectQuery: *spans
    - uow: correct
      write:
        - { mutation: amend, 'on': 0, entity: parallax.compatibility.CoverageSpan, row: { id: 1, amount: 150 }, validFrom: '2024-03-01T00:00:00.000000Z', at: '2024-10-01T00:00:00.000000Z' }
        - { mutation: amend, 'on': 1, entity: parallax.compatibility.CoverageLedger, row: { id: 1, label: l }, validFrom: '2024-03-01T00:00:00.000000Z', at: '2024-10-01T00:00:00.000000Z' }
    - uow: correct
      objectQuery: *ledgers
then: {}
";

#[test]
fn coverage_a_flush_reads_last_or_without_dml_is_the_flushs_and_not_the_finds() {
    let twin = "shared-coverage-layout-twin-columns.yaml";
    let files = ["models", "fixtures"].map(|folder| {
        let path = format!("{folder}/{twin}");
        let text = fs::read_to_string(root().join("core/compatibility").join(&path)).unwrap();
        (path, text)
    });
    let files = files
        .each_ref()
        .map(|(path, text)| (path.as_str(), text.as_str()));
    let envelope = run_from_scratch("settled-coverage", &files, SETTLED_COVERAGE);
    let emitted: Vec<(&str, &str)> = sequence(get(&envelope, "emissions"))
        .iter()
        .map(|emission| {
            let sql = text(get(emission, "sql"));
            let pointer = text(get(emission, "casePointer"));
            (pointer, sql.split(' ').next().unwrap())
        })
        .collect();
    assert_eq!(
        emitted,
        [
            ("/scenario/0/objectQuery", "select"),
            ("/scenario/1/objectQuery", "select"),
            ("/scenario/3/objectQuery", "select"),
            ("/scenario/5/flush", "update"),
            ("/scenario/5/flush", "insert"),
            ("/scenario/5/objectQuery", "select"),
        ],
        "{envelope:?}"
    );
    let calls: Vec<_> = sequence(
        get(&envelope, "observations").and_then(|observed| get(observed, "stepDatabaseCalls")),
    )
    .iter()
    .map(|step| get(step, "databaseCalls").cloned().unwrap())
    .collect();
    assert_eq!(
        calls,
        [1, 1, 0, 2, 0, 5].map(|calls| JsonValue::Integer(Integer::from(calls)))
    );
}

#[test]
fn each_stream_root_keeps_its_authored_bind_order() {
    let read = |sql: &str, binds: &str| {
        (
            "/objectQuery".to_owned(),
            None,
            sql.to_owned(),
            parse_json(binds).unwrap(),
        )
    };
    let pages = |child: &str, next: &str| {
        compared(vec![
            read("select id from root limit ?", "[2]"),
            read("select id from child where parent = any(?)", child),
            read("select id from root where id = any(?) limit ?", next),
        ])
    };
    let stated = pages("[[1,2]]", "[[1,2],2]");
    assert_eq!(stated, pages("[[2,1]]", "[[1,2],2]"));
    assert_ne!(stated, pages("[[1,2]]", "[[2,1],2]"));
}
