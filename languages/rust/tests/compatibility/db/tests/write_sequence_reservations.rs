//! A write sequence run through the in-process adapter against the pinned
//! server: each entry takes keys only from blocks it reserved itself.

use std::fs;
use std::path::{Path, PathBuf};

use parallax_conformance::Adapter;
use parallax_fixture_db::provisioner;
use parallax_yaml_json::{JsonValue, parse_json};

fn checkout() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../..")
        .canonicalize()
        .unwrap()
}

/// A checkout beneath the system's temporary directory that holds the
/// claim's pages, the `pk-sequence` model and the default binding, and
/// `case` as its one case, answering the checkout and the case's path.
fn scratch_case(case: &str) -> (PathBuf, PathBuf) {
    let source = checkout();
    let root = std::env::temp_dir().join(format!(
        "parallax-write-sequence-reservations-{}",
        std::process::id()
    ));
    for path in [
        "core/spec/slices.md",
        "languages/rust/spec/rust.md",
        "core/compatibility/models/pk-sequence.yaml",
        "core/compatibility/bindings/default.yaml",
    ] {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(source.join(path), target).unwrap();
    }
    let path = root.join("core/compatibility/cases/m-pk-gen-010-two-units.yaml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, case).unwrap();
    (root, path)
}

const TWO_UNITS: &str = "\
model: models/pk-sequence.yaml
tags: [m-pk-gen, m-unit-work, sequence, write-sequence, slice-snapshot-1]
shape: writeSequence
compileEligibility: { mode: run-only, reason: query-result-dependent }
when:
  writeSequence:
    - { mutation: insert, entity: parallax.compatibility.Pass, statements: 1, rows: [{ zone: north }] }
    - { mutation: insert, entity: parallax.compatibility.Pass, statements: 1, rows: [{ zone: south }] }
then:
  databaseCalls: 4
";

fn get<'v>(value: &'v JsonValue, key: &str) -> Option<&'v JsonValue> {
    match value {
        JsonValue::Mapping(mapping) => mapping.get(key),
        _ => None,
    }
}

#[test]
fn each_write_sequence_entry_takes_keys_only_from_blocks_it_reserved() {
    let (root, path) = scratch_case(TWO_UNITS);
    let adapter = Adapter::load(root).unwrap().with_provisioner(provisioner());
    let envelope = parse_json(&adapter.run(&path, "pg-full").unwrap().to_json()).unwrap();
    let Some(JsonValue::Sequence(emissions)) = get(&envelope, "emissions") else {
        panic!("the run emitted nothing: {envelope:?}");
    };
    let observed: Vec<(Option<&JsonValue>, Option<&JsonValue>, Option<&JsonValue>)> = emissions
        .iter()
        .map(|emission| {
            (
                get(emission, "casePointer"),
                get(emission, "purpose"),
                get(emission, "binds"),
            )
        })
        .collect();
    let expected = parse_json(
        r#"[
            ["/writeSequence/0", "reservation", ["px.pass_seq"]],
            ["/writeSequence/0", null, [1, "north"]],
            ["/writeSequence/1", "reservation", ["px.pass_seq"]],
            ["/writeSequence/1", null, [4, "south"]]
        ]"#,
    )
    .unwrap();
    let JsonValue::Sequence(expected) = &expected else {
        unreachable!()
    };
    let expected: Vec<(Option<&JsonValue>, Option<&JsonValue>, Option<&JsonValue>)> = expected
        .iter()
        .map(|entry| {
            let JsonValue::Sequence(fields) = entry else {
                unreachable!()
            };
            let purpose = (fields[1] != JsonValue::Null).then_some(&fields[1]);
            (Some(&fields[0]), purpose, Some(&fields[2]))
        })
        .collect();
    assert_eq!(observed, expected);
}
