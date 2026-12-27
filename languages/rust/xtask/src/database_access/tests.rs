use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{ANCHORS, Finding, SCANNED, check};
use crate::topology::rust_sources;

const FIXTURE_SOURCE: &str = r#"
pub fn provisioner() -> Provisioner { Provisioner(()) }
fn docker() { Command::new("docker"); }
fn state() -> PathBuf { temp_dir().join("parallax-fixture-db") }
fn endpoint() -> PostgresEndpoint { PostgresEndpoint::new(conninfo(), password()) }
"#;

fn sources(files: &[(&str, &str)]) -> BTreeMap<PathBuf, String> {
    [("tests/_support/db/src/lib.rs", FIXTURE_SOURCE)]
        .iter()
        .chain(files)
        .map(|(file, text)| (PathBuf::from(file), (*text).to_owned()))
        .collect()
}

#[test]
fn the_repository_keeps_database_access_in_the_fixture() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace root");
    let repository: BTreeMap<PathBuf, String> = SCANNED
        .iter()
        .flat_map(|directory| rust_sources(root, Path::new(directory)).expect("readable sources"))
        .collect();

    assert_eq!(check(&repository), []);
}

#[test]
fn the_fixture_alone_spelling_every_anchor_passes() {
    assert_eq!(check(&sources(&[])), []);
}

#[test]
fn docker_outside_the_fixture_fails() {
    let found = check(&sources(&[(
        "tests/provider_contract/db/tests/escape.rs",
        "fn start() {\n    Command::new(\"docker\").arg(\"run\");\n}\n",
    )]));

    assert_eq!(
        found,
        [Finding::Docker {
            file: PathBuf::from("tests/provider_contract/db/tests/escape.rs"),
            line: 2,
        }]
    );
}

#[test]
fn docker_by_path_outside_the_fixture_fails() {
    let found = check(&sources(&[(
        "tests/api/dbfree/tests/escape.rs",
        "fn start() {\n    Command::new(\"/usr/bin/docker\");\n    Command::new(r\"C:\\bin\\docker\");\n    Command::new(\"dockerd\");\n}\n",
    )]));

    assert_eq!(
        found,
        [2, 3].map(|line| Finding::Docker {
            file: PathBuf::from("tests/api/dbfree/tests/escape.rs"),
            line,
        })
    );
}

#[test]
fn the_fixture_state_outside_the_fixture_fails_raw_or_not() {
    let found = check(&sources(&[(
        "crates/parallax-conformance/src/server.rs",
        "const A: &str = \"/tmp/parallax-fixture-db/x.address\";\nconst B: &str = r#\"parallax-fixture-db\"#;\n",
    )]));

    assert_eq!(
        found,
        [
            Finding::FixtureState {
                file: PathBuf::from("crates/parallax-conformance/src/server.rs"),
                line: 1,
            },
            Finding::FixtureState {
                file: PathBuf::from("crates/parallax-conformance/src/server.rs"),
                line: 2,
            },
        ]
    );
}

#[test]
fn documentation_naming_docker_is_no_access() {
    assert_eq!(
        check(&sources(&[(
            "tests/api/dbfree/tests/notes.rs",
            "/// docker\n#[doc = \"docker\"]\nfn documented() {}\n",
        )])),
        []
    );
}

#[test]
fn only_the_conformance_binary_root_provisions() {
    let call = "fn run() { let databases = provisioner(); }\n";
    let found = check(&sources(&[
        ("crates/parallax-conformance/src/main.rs", call),
        ("crates/parallax-conformance/src/adapter.rs", call),
        ("crates/parallax-case-runner/src/main.rs", call),
        ("crates/parallax-case-runner/src/set_up/fixtures.rs", call),
        ("tests/provider_contract/db/tests/common/mod.rs", call),
    ]));

    assert_eq!(
        found,
        [
            "crates/parallax-case-runner/src/main.rs",
            "crates/parallax-case-runner/src/set_up/fixtures.rs",
            "crates/parallax-conformance/src/adapter.rs",
        ]
        .map(|file| Finding::Provisioner {
            file: PathBuf::from(file),
            line: 1,
        })
    );
}

#[test]
fn tests_and_the_corpus_crates_take_their_endpoints_from_the_fixture() {
    let construction = "fn endpoint() { PostgresEndpoint::new(\"host=x\", password) }\n";
    let found = check(&sources(&[
        ("tests/provider_contract/db/tests/startup.rs", construction),
        ("tests/api/db/tests/guide.rs", construction),
        ("tests/api/db/tests/common/guide.rs", construction),
        ("crates/parallax-conformance/src/main.rs", construction),
        ("crates/parallax-case-runner/src/perform.rs", construction),
        (
            "crates/parallax-postgres/src/endpoint/tests.rs",
            construction,
        ),
    ]));

    assert_eq!(
        found,
        [
            Finding::Endpoint {
                file: PathBuf::from("crates/parallax-case-runner/src/perform.rs"),
                line: 1,
            },
            Finding::Endpoint {
                file: PathBuf::from("crates/parallax-conformance/src/main.rs"),
                line: 1,
            },
            Finding::Endpoint {
                file: PathBuf::from("tests/api/db/tests/common/guide.rs"),
                line: 1,
            },
            Finding::Endpoint {
                file: PathBuf::from("tests/provider_contract/db/tests/startup.rs"),
                line: 1,
            },
        ]
    );
}

#[test]
fn a_fixture_no_longer_spelling_an_anchor_fails() {
    let mut renamed = sources(&[]);
    renamed.insert(
        PathBuf::from("tests/_support/db/src/lib.rs"),
        FIXTURE_SOURCE.replace("provisioner()", "databases()"),
    );

    assert_eq!(
        check(&renamed),
        [Finding::MissingAnchor {
            anchor: ANCHORS[2].1
        }]
    );
}

#[test]
fn an_unlexable_source_fails() {
    let found = check(&sources(&[(
        "tests/unit/dbfree/tests/broken.rs",
        "fn broken( {",
    )]));

    assert!(
        matches!(found.as_slice(), [Finding::Unlexable { file, .. }] if file == Path::new("tests/unit/dbfree/tests/broken.rs")),
        "{found:?}"
    );
}
