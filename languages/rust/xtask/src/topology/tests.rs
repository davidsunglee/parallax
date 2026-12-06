//! The check over the real repository, with one drift canary per independent
//! boundary, and over small fixture workspaces for child scopes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use super::scope::Scope;
use super::{BINDING_PAGE, CORE_GRAPH, Inputs, NEXTEST_CONFIGURATION, SLICES, Violation, check};
use crate::test_support::{WORKSPACE_ROOT, metadata_of, package};
use crate::workspace::{Workspace, cargo};

/// The inputs as text and JSON, so one boundary at a time can drift.
struct Fixture {
    packages: Vec<Value>,
    root: String,
    page: String,
    graph: String,
    slices: String,
    nextest: String,
    sources: BTreeMap<PathBuf, String>,
}

fn replace_once(text: &mut String, old: &str, new: &str) {
    assert_eq!(text.matches(old).count(), 1, "`{old}` occurs exactly once");
    *text = text.replacen(old, new, 1);
}

fn scope(name: &str) -> Scope {
    Scope::parse(name).expect("a scope")
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

impl Fixture {
    /// The repository's own inputs: Cargo's metadata for this workspace, the
    /// binding page, core's module graph and the nextest configuration.
    fn repository() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the workspace root");
        let output = Command::new(cargo())
            .current_dir(root)
            .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
            .output()
            .expect("cargo metadata runs");
        assert!(output.status.success(), "cargo metadata succeeds");
        let metadata: Value = serde_json::from_slice(&output.stdout).expect("cargo's document");
        let read =
            |relative: &str| fs::read_to_string(root.join(relative)).expect("a readable input");
        Self {
            packages: metadata["packages"].as_array().expect("packages").clone(),
            root: metadata["workspace_root"]
                .as_str()
                .expect("a root")
                .to_owned(),
            page: read(BINDING_PAGE),
            graph: read(CORE_GRAPH),
            slices: read(SLICES),
            nextest: read(NEXTEST_CONFIGURATION),
            sources: BTreeMap::new(),
        }
    }

    fn violations(&self) -> Vec<Violation> {
        let mut metadata: Value =
            serde_json::from_str(&metadata_of(&self.packages, &json!({"test-root": "tests"})))
                .expect("a document");
        metadata["workspace_root"] = json!(self.root);
        let workspace = Workspace::from_metadata(&metadata.to_string()).expect("a workspace");
        let inputs = Inputs::new(
            workspace,
            &self.page,
            &self.graph,
            &self.slices,
            &self.nextest,
            self.sources.clone(),
        )
        .expect("readable declarations");
        check(&inputs)
    }

    fn package_mut(&mut self, name: &str) -> &mut Value {
        self.packages
            .iter_mut()
            .find(|package| package["name"] == name)
            .expect("the package")
    }

    fn depend(&mut self, name: &str, dependency: &str, kind: Option<&str>) {
        self.package_mut(name)["dependencies"]
            .as_array_mut()
            .expect("dependencies")
            .push(json!({"name": dependency, "kind": kind}));
    }

    /// A package whose manifest sits at `directory`, given relative to the
    /// workspace root.
    fn add(&mut self, name: &str, directory: &str, dependencies: &[(&str, Option<&str>)]) {
        let mut added = package(name, directory, dependencies);
        added["manifest_path"] = json!(format!("{}/{directory}/Cargo.toml", self.root));
        self.packages.push(added);
    }

    fn remove(&mut self, name: &str) {
        self.packages.retain(|package| package["name"] != name);
    }
}

#[test]
fn the_repository_matches_its_declarations() {
    assert_eq!(Fixture::repository().violations(), []);
}

#[test]
fn a_manifest_declaring_a_crate_its_scope_is_not_allowed_fails() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-core", "parallax-postgres", None);

    let violations = repository.violations();

    assert!(
        violations.contains(&Violation::ForbiddenDependency {
            package: "parallax-core".to_owned(),
            dependency: "parallax-postgres".to_owned(),
            scope: scope("parallax_core"),
        }),
        "{violations:?}"
    );
}

#[test]
fn a_development_dependency_is_held_to_the_same_allowance() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-descriptor", "parallax-postgres", Some("dev"));

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-descriptor".to_owned(),
            dependency: "parallax-postgres".to_owned(),
            scope: scope("parallax_descriptor"),
        }]
    );
}

#[test]
fn a_second_table_row_narrowed_alone_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| `parallax_conformance` | `parallax`, `parallax_descriptor`, `parallax_postgres` |",
        "| `parallax_conformance` | `parallax`, `parallax_descriptor` |",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-conformance".to_owned(),
            dependency: "parallax-postgres".to_owned(),
            scope: scope("parallax_conformance"),
        }]
    );
}

#[test]
fn a_core_edge_removed_alone_withdraws_the_allowance_it_carried() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.graph,
        "m-descriptor --> m-core\n",
        "m-descriptor --> m-case-format\n",
    );
    replace_once(&mut repository.graph, "m-descriptor --> m-metamodel\n", "");
    replace_once(
        &mut repository.graph,
        "m-descriptor --> m-inheritance\n",
        "",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-descriptor".to_owned(),
            dependency: "parallax-core".to_owned(),
            scope: scope("parallax_descriptor"),
        }]
    );
}

#[test]
fn an_allowance_reaches_no_crate_through_another() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-conformance", "parallax-macros", None);
    replace_once(
        &mut repository.page,
        "| `parallax-conformance` | development-only | `parallax_conformance` | (none) | `parallax`, `parallax-descriptor`, `parallax-postgres` |",
        "| `parallax-conformance` | development-only | `parallax_conformance` | (none) | `parallax`, `parallax-descriptor`, `parallax-macros`, `parallax-postgres` |",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-conformance".to_owned(),
            dependency: "parallax-macros".to_owned(),
            scope: scope("parallax_conformance"),
        }]
    );
}

#[test]
fn an_artifact_row_edited_alone_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| (none) | `parallax-core`, `parallax-macros` |",
        "| (none) | `parallax-core` |",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ArtifactDependencies {
            artifact: "parallax".to_owned(),
            declared: names(&["parallax-core"]),
            manifest: names(&["parallax-core", "parallax-macros"]),
        }]
    );
}

#[test]
fn a_manifest_declaring_fewer_than_allowed_still_matches_its_artifact_row() {
    let mut repository = Fixture::repository();
    let parallax = repository.package_mut("parallax");
    parallax["dependencies"] = json!([{"name": "parallax-core", "kind": null}]);

    assert_eq!(
        repository.violations(),
        [Violation::ArtifactDependencies {
            artifact: "parallax".to_owned(),
            declared: names(&["parallax-core", "parallax-macros"]),
            manifest: names(&["parallax-core"]),
        }]
    );
}

#[test]
fn a_development_dependency_is_no_artifact_dependency() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-conformance", "parallax", Some("dev"));

    assert_eq!(repository.violations(), []);
}

#[test]
fn a_restricted_package_outside_its_grantees_fails() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-postgres", "tokio-postgres", None);
    repository.depend("parallax-core", "tokio-postgres", None);

    assert_eq!(
        repository.violations(),
        [Violation::RestrictedDependency {
            package: "parallax-core".to_owned(),
            external: "tokio_postgres".to_owned(),
        }]
    );
}

#[test]
fn a_restricted_grant_withdrawn_alone_fails() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-postgres", "tokio-postgres", None);
    replace_once(
        &mut repository.page,
        "| `tokio_postgres` | `parallax_postgres`, `parallax_conformance` |",
        "| `tokio_postgres` | `parallax_conformance` |",
    );

    assert_eq!(
        repository.violations(),
        [Violation::RestrictedDependency {
            package: "parallax-postgres".to_owned(),
            external: "tokio_postgres".to_owned(),
        }]
    );
}

#[test]
fn a_crate_outside_every_scope_fails() {
    let mut repository = Fixture::repository();
    repository.add("parallax-extra", "crates/parallax-extra", &[]);

    assert_eq!(
        repository.violations(),
        [
            Violation::UndeclaredScope {
                package: "parallax-extra".to_owned(),
                scope: scope("parallax_extra"),
            },
            Violation::UndeclaredArtifact {
                package: "parallax-extra".to_owned()
            },
        ]
    );
}

#[test]
fn a_support_scope_without_its_crate_fails() {
    let mut repository = Fixture::repository();
    repository.remove("parallax-macros");
    repository.package_mut("parallax")["dependencies"] =
        json!([{"name": "parallax-core", "kind": null}]);
    replace_once(
        &mut repository.page,
        "| (none) | `parallax-core`, `parallax-macros` |",
        "| (none) | `parallax-core` |",
    );

    assert_eq!(
        repository.violations(),
        [
            Violation::MissingScope {
                scope: scope("parallax_macros")
            },
            Violation::UnknownArtifact {
                artifact: "parallax-macros".to_owned()
            },
        ]
    );
}

#[test]
fn a_planned_scope_owning_a_claimed_module_fails() {
    let mut repository = Fixture::repository();
    replace_once(&mut repository.page, "\"m-model-evolution\", ", "");

    assert_eq!(
        repository.violations(),
        [Violation::MissingScope {
            scope: scope("parallax_evolution")
        }]
    );
}

#[test]
fn a_scope_owning_two_claimed_modules_fails() {
    let mut repository = Fixture::repository();
    replace_once(&mut repository.page, "\"m-auto-retry\", ", "");
    replace_once(&mut repository.page, "\"m-concurrency\",", "");

    assert_eq!(
        repository.violations(),
        [Violation::SharedClaimedScope {
            scope: scope("parallax_core"),
            modules: vec!["m-auto-retry".to_owned(), "m-concurrency".to_owned()],
        }]
    );
}

#[test]
fn a_prerequisite_outside_the_claim_is_never_claimed() {
    let mut repository = Fixture::repository();
    replace_once(&mut repository.page, "\"m-core\", ", "");

    assert_eq!(repository.violations(), []);
}

#[test]
fn a_mapped_module_core_does_not_name_or_reach_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.graph,
        "m-dialect --> m-core\n",
        "m-dialect --> m-core\nm-dialect --> m-unmapped\n",
    );
    replace_once(
        &mut repository.page,
        "| `m-wire` | `parallax_core` |",
        "| `m-wire` | `parallax_core` |\n| `m-renamed` | `parallax_core` |",
    );

    assert_eq!(
        repository.violations(),
        [
            Violation::UnknownModule {
                module: "m-renamed".to_owned()
            },
            Violation::UnmappedEdgeTarget {
                module: "m-dialect".to_owned(),
                target: "m-unmapped".to_owned(),
            },
        ]
    );
}

#[test]
fn a_member_out_of_place_or_misnamed_fails() {
    let mut repository = Fixture::repository();
    repository.add("parallax-nested", "crates/group/parallax-nested", &[]);
    repository.add("parallax-test-api", "tests/api/dbfree", &[]);
    repository.add("parallax-fixture-dbfree", "tests/_support/dbfree", &[]);

    let violations = repository.violations();

    for expected in [
        Violation::Misplaced {
            package: "parallax-nested".to_owned(),
            directory: PathBuf::from("crates/group/parallax-nested"),
            expected: None,
        },
        Violation::Misplaced {
            package: "parallax-test-api".to_owned(),
            directory: PathBuf::from("tests/api/dbfree"),
            expected: Some("parallax-test-api-dbfree".to_owned()),
        },
        Violation::UnknownClass {
            package: "parallax-fixture-dbfree".to_owned(),
            class: "dbfree".to_owned(),
        },
    ] {
        assert!(
            violations.contains(&expected),
            "{expected:?} in {violations:?}"
        );
    }
}

#[test]
fn a_crate_keeping_its_own_tests_fails() {
    let mut repository = Fixture::repository();
    repository.package_mut("parallax-core")["targets"] =
        json!([{"kind": ["lib"]}, {"kind": ["test"]}, {"kind": ["example"]}]);

    assert_eq!(
        repository.violations(),
        [
            Violation::OwnTestTarget {
                package: "parallax-core".to_owned(),
                kind: "test".to_owned()
            },
            Violation::OwnTestTarget {
                package: "parallax-core".to_owned(),
                kind: "example".to_owned()
            },
        ]
    );
}

/// The repository with a `db` class: its fixture crate, its profile, and one
/// API test package of each class.
fn with_database_class() -> Fixture {
    let mut repository = Fixture::repository();
    repository.add("parallax-fixture-db", "tests/_support/db", &[]);
    repository.add(
        "parallax-test-api-db",
        "tests/api/db",
        &[("parallax", None), ("parallax-fixture-db", None)],
    );
    repository.add(
        "parallax-test-api-dbfree",
        "tests/api/dbfree",
        &[("parallax-postgres", None)],
    );
    repository.nextest = "[profile.dbfree]\ndefault-filter = 'not rdeps(parallax-fixture-db)'\n\
                          [profile.db]\ndefault-filter = 'rdeps(parallax-fixture-db)'\n"
        .to_owned();
    repository
}

#[test]
fn a_class_with_its_fixture_crate_and_derived_filters_passes() {
    assert_eq!(with_database_class().violations(), []);
}

#[test]
fn a_test_package_reaching_another_class_fixture_fails() {
    let mut repository = with_database_class();
    repository.depend(
        "parallax-test-api-dbfree",
        "parallax-fixture-db",
        Some("dev"),
    );

    assert_eq!(
        repository.violations(),
        [Violation::FixtureDependencies {
            package: "parallax-test-api-dbfree".to_owned(),
            expected: names(&[]),
            actual: names(&["parallax-fixture-db"]),
        }]
    );
}

#[test]
fn a_test_package_without_its_class_fixture_fails() {
    let mut repository = with_database_class();
    repository.package_mut("parallax-test-api-db")["dependencies"] =
        json!([{"name": "parallax", "kind": null}]);

    assert_eq!(
        repository.violations(),
        [Violation::FixtureDependencies {
            package: "parallax-test-api-db".to_owned(),
            expected: names(&["parallax-fixture-db"]),
            actual: names(&[]),
        }]
    );
}

#[test]
fn a_test_package_is_held_to_its_surface_scope() {
    let mut repository = with_database_class();
    repository.depend("parallax-test-api-dbfree", "parallax-core", None);

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-test-api-dbfree".to_owned(),
            dependency: "parallax-core".to_owned(),
            scope: scope("parallax_test_api"),
        }]
    );
}

#[test]
fn a_profile_filter_the_fixtures_do_not_derive_fails() {
    let mut repository = with_database_class();
    replace_once(
        &mut repository.nextest,
        "'not rdeps(parallax-fixture-db)'",
        "'all()'",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ProfileFilter {
            class: "dbfree".to_owned(),
            expected: "not rdeps(parallax-fixture-db)".to_owned(),
            actual: Some("all()".to_owned()),
        }]
    );
}

#[test]
fn a_profile_without_its_fixture_crate_fails() {
    let mut repository = Fixture::repository();
    repository
        .nextest
        .push_str("[profile.db]\ndefault-filter = 'rdeps(parallax-fixture-db)'\n");

    assert_eq!(
        repository.violations(),
        [Violation::ProfileWithoutFixture {
            class: "db".to_owned()
        }]
    );
}

#[test]
fn a_catalog_without_the_resource_free_class_fails() {
    let mut repository = Fixture::repository();
    repository.nextest = "[profile.unit]\ndefault-filter = 'all()'\n".to_owned();

    let violations = repository.violations();

    assert!(
        violations.contains(&Violation::MissingProfile {
            class: "dbfree".to_owned()
        }),
        "{violations:?}"
    );
}

#[test]
fn the_resource_free_filter_excludes_every_fixture() {
    assert_eq!(super::resource_free_filter(&[]), "all()");
    assert_eq!(
        super::resource_free_filter(&["parallax-fixture-db"]),
        "not rdeps(parallax-fixture-db)"
    );
    assert_eq!(
        super::resource_free_filter(&["parallax-fixture-cost", "parallax-fixture-db"]),
        "not (rdeps(parallax-fixture-cost) | rdeps(parallax-fixture-db))"
    );
}

const ENGINE_GRAPH: &str = "\
```dependency-graph
m-edit --> m-core
m-sql --> m-edit
m-wire --> m-core
m-snapshot --> m-sql
```
";

/// The engine fixture leaves its crate-wide module and one child's unclaimed.
const BASELINE_UNCLAIMED: &str = "\"m-core\", \"m-wire\"";

const ENGINE_SLICES: &str = "\
```json
{\"capabilities\": {\"modules\": [\"m-core\", \"m-edit\", \"m-snapshot\", \"m-sql\", \"m-wire\"], \"caseTags\": {\"include\": [\"s\"]}}}
```
";

const ENGINE_NEXTEST: &str = "[profile.dbfree]\ndefault-filter = 'all()'\n";

fn engine_page(unclaimed: &str, extra_grants: &str) -> String {
    format!(
        "\
```language-binding
{{\"slice\": \"s\", \"unclaimed\": [{unclaimed}]}}
```

## 7. Source

| Behavioral module | Enforcement scope |
|---|---|
| `m-core` | `engine` |
| `m-edit` | `engine::edit` |
| `m-snapshot` | `app` |
| `m-sql` | `engine::sql` |
| `m-wire` | `engine::wire` |

| Enforcement scope | Allowed direct first-party dependencies |
|---|---|
| `app` | (none) |
| `engine` | (none) |
{extra_grants}| `xtask` | (none) |

| Restricted external package | Granted enforcement scopes |
|---|---|

| Child enforcement scope | Parent enforcement scope | Import policy |
|---|---|---|
| `engine::edit` | `engine` | ordinary |
| `engine::sql` | `engine` | ordinary |
| `engine::wire` | `engine` | ordinary |

## 8. Artifacts

| Artifact/package | Depends on artifacts |
|---|---|
| `engine` | (none) |
| `app` | `engine` |
| `xtask` | (none) |
"
    )
}

/// A workspace whose `engine` crate holds three child scopes.
fn engine() -> Fixture {
    let source = |path: &str, text: &str| (PathBuf::from(path), text.to_owned());
    Fixture {
        packages: vec![
            package("engine", "crates/engine", &[]),
            package("app", "crates/app", &[("engine", None)]),
            package("xtask", "xtask", &[]),
        ],
        root: WORKSPACE_ROOT.to_owned(),
        page: engine_page(BASELINE_UNCLAIMED, ""),
        graph: ENGINE_GRAPH.to_owned(),
        slices: ENGINE_SLICES.to_owned(),
        nextest: ENGINE_NEXTEST.to_owned(),
        sources: [
            source(
                "crates/engine/src/lib.rs",
                "mod edit;\nmod sql;\nmod wire;\npub use crate::wire::Codec;\n",
            ),
            source("crates/engine/src/edit.rs", "use crate::Root;\n"),
            source(
                "crates/engine/src/sql.rs",
                "use crate::{edit::Draft, edit};\nmod render;\n",
            ),
            source("crates/engine/src/sql/render.rs", "use crate::edit;\n"),
            source("crates/engine/src/wire/mod.rs", "pub struct Codec;\n"),
        ]
        .into_iter()
        .collect(),
    }
}

fn ungranted(file: &str, line: usize, path: &str, child: &str, target: &str) -> Violation {
    Violation::UngrantedPath {
        file: PathBuf::from(file),
        line,
        path: path.to_owned(),
        scope: scope(child),
        target: scope(target),
    }
}

#[test]
fn child_scope_paths_along_core_edges_pass() {
    assert_eq!(engine().violations(), []);
}

#[test]
fn a_child_path_reaching_a_scope_no_edge_allows_fails() {
    let mut engine = engine();
    engine.sources.insert(
        PathBuf::from("crates/engine/src/sql/render.rs"),
        "use crate::edit;\nuse crate::{\n    wire::Codec,\n};\n".to_owned(),
    );
    engine.sources.insert(
        PathBuf::from("crates/engine/src/edit.rs"),
        "use crate::sql::Plan;\n".to_owned(),
    );

    assert_eq!(
        engine.violations(),
        [
            ungranted(
                "crates/engine/src/edit.rs",
                1,
                "sql::Plan",
                "engine::edit",
                "engine::sql"
            ),
            ungranted(
                "crates/engine/src/sql/render.rs",
                2,
                "wire::Codec",
                "engine::sql",
                "engine::wire"
            ),
        ]
    );
}

#[test]
fn a_second_table_row_grants_a_child_more_than_its_edges() {
    let mut engine = engine();
    engine.page = engine_page(BASELINE_UNCLAIMED, "| `engine::sql` | `engine::wire` |\n");
    engine.sources.insert(
        PathBuf::from("crates/engine/src/sql/render.rs"),
        "use crate::wire::Codec;\n".to_owned(),
    );

    assert_eq!(engine.violations(), []);
}

#[test]
fn relative_and_crate_wide_paths_stay_ungraded() {
    let mut engine = engine();
    engine.sources.insert(
        PathBuf::from("crates/engine/src/edit.rs"),
        "use super::sql::Plan;\nuse self::inner::X;\n// crate::wire\n".to_owned(),
    );
    engine.sources.insert(
        PathBuf::from("crates/engine/src/lib.rs"),
        "use crate::sql::Plan;\nuse crate::edit::Draft;\n".to_owned(),
    );

    assert_eq!(engine.violations(), []);
}

#[test]
fn a_child_path_to_the_crate_wide_scope_needs_an_allowance() {
    let mut engine = engine();
    engine.sources.insert(
        PathBuf::from("crates/engine/src/sql.rs"),
        "mod render;\nuse crate::Root;\n".to_owned(),
    );
    engine.sources.insert(
        PathBuf::from("crates/engine/src/wire/mod.rs"),
        "use crate::Root;\n".to_owned(),
    );

    assert_eq!(
        engine.violations(),
        [ungranted(
            "crates/engine/src/sql.rs",
            2,
            "Root",
            "engine::sql",
            "engine"
        )]
    );
}

#[test]
fn a_child_module_may_be_missing_only_while_unclaimed() {
    let mut engine = engine();
    engine
        .sources
        .remove(Path::new("crates/engine/src/wire/mod.rs"));
    engine.sources.insert(
        PathBuf::from("crates/engine/src/lib.rs"),
        "mod edit;\nmod sql;\n".to_owned(),
    );
    assert_eq!(engine.violations(), []);

    engine.page = engine_page("\"m-core\"", "");

    assert_eq!(
        engine.violations(),
        [Violation::MissingScope {
            scope: scope("engine::wire")
        }]
    );
}

#[test]
fn a_claimed_module_left_in_a_crate_with_children_fails() {
    let mut engine = engine();
    engine.page = engine_page("\"m-wire\"", "");

    assert_eq!(
        engine.violations(),
        [Violation::ClaimedModuleOutsideChild {
            module: "m-core".to_owned(),
            scope: scope("engine"),
        }]
    );
}

#[test]
fn a_crate_counts_its_children_allowances() {
    let mut engine = engine();
    engine.packages[1]["dependencies"] = json!([]);
    engine.packages[0]["dependencies"] = json!([{"name": "app", "kind": null}]);
    engine.page = engine_page(BASELINE_UNCLAIMED, "| `engine::sql` | `app` |\n").replace(
        "| `engine` | (none) |\n| `app` | `engine` |",
        "| `engine` | `app` |\n| `app` | (none) |",
    );

    assert_eq!(engine.violations(), []);
}
