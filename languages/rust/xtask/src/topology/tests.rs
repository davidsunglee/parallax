//! The check over the real repository, with one drift canary per independent
//! boundary, and over a small fixture workspace for child scopes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use super::scope::Scope;
use super::{
    BINDING_PAGE, CORE_GRAPH, Inputs, NEXTEST_CONFIGURATION, SLICES, Violation, artifact_sources,
    check,
};
use crate::test_support::{metadata_of, package, target};
use crate::workspace::{Workspace, cargo};

/// The inputs as text and JSON, so one boundary at a time can drift.
struct Fixture {
    /// Cargo's metadata document.
    metadata: Value,
    page: String,
    graph: String,
    slices: String,
    nextest: String,
    sources: BTreeMap<PathBuf, String>,
}

/// The external packages the binding page lists for `parallax-core`.
const CORE_EXTERNALS: [&str; 5] = ["jiff", "rust_decimal", "serde", "sha2", "uuid"];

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

/// `metadata` with each dependency on a package of the document given that
/// package's directory, as Cargo gives a path dependency's, where it states
/// no path of its own.
fn linked(mut metadata: Value) -> Value {
    let directories: BTreeMap<String, Value> = metadata["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .map(|package| {
            let manifest = package["manifest_path"].as_str().expect("a manifest path");
            let directory = Path::new(manifest).parent().expect("a directory");
            (
                package["name"].as_str().expect("a name").to_owned(),
                json!(directory),
            )
        })
        .collect();
    metadata["packages"]
        .as_array_mut()
        .expect("packages")
        .iter_mut()
        .flat_map(|package| {
            package["dependencies"]
                .as_array_mut()
                .expect("dependencies")
                .iter_mut()
        })
        .filter(|dependency| dependency.get("path").is_none())
        .for_each(|dependency| {
            if let Some(directory) = dependency["name"]
                .as_str()
                .and_then(|name| directories.get(name))
            {
                dependency["path"] = directory.clone();
            }
        });
    metadata
}

impl Fixture {
    /// The repository's own inputs: Cargo's metadata for this workspace, the
    /// binding page, core's module graph, the nextest configuration and the
    /// sources the check reads.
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
        let workspace = Workspace::from_metadata(&metadata.to_string()).expect("a workspace");
        let read =
            |relative: &str| fs::read_to_string(root.join(relative)).expect("a readable input");
        Self {
            sources: artifact_sources(workspace.root(), &workspace).expect("readable sources"),
            metadata,
            page: read(BINDING_PAGE),
            graph: read(CORE_GRAPH),
            slices: read(SLICES),
            nextest: read(NEXTEST_CONFIGURATION),
        }
    }

    fn inputs(&self) -> Result<Inputs, super::InputError> {
        let metadata = linked(self.metadata.clone());
        let workspace = Workspace::from_metadata(&metadata.to_string()).expect("a workspace");
        Inputs::new(
            workspace,
            &self.page,
            &self.graph,
            &self.slices,
            &self.nextest,
            self.sources.clone(),
        )
    }

    fn violations(&self) -> Vec<Violation> {
        check(&self.inputs().expect("readable declarations"))
    }

    fn root(&self) -> String {
        self.metadata["workspace_root"]
            .as_str()
            .expect("a root")
            .to_owned()
    }

    fn packages_mut(&mut self) -> &mut Vec<Value> {
        self.metadata["packages"].as_array_mut().expect("packages")
    }

    fn package_mut(&mut self, name: &str) -> &mut Value {
        self.packages_mut()
            .iter_mut()
            .find(|package| package["name"] == name)
            .expect("the package")
    }

    fn undepend(&mut self, name: &str, dependency: &str) {
        self.package_mut(name)["dependencies"]
            .as_array_mut()
            .expect("dependencies")
            .retain(|declared| declared["name"] != dependency);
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
        added["manifest_path"] = json!(format!("{}/{directory}/Cargo.toml", self.root()));
        self.packages_mut().push(added);
    }

    fn remove(&mut self, name: &str) {
        self.packages_mut()
            .retain(|package| package["name"] != name);
    }
}

#[test]
fn the_repository_matches_its_declarations() {
    let loaded = Inputs::load().expect("the repository's inputs");

    assert_eq!(check(&loaded), []);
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
        "| `parallax_conformance` | `parallax_descriptor`, `parallax_fixture_db`, `parallax_yaml_json` |",
        "| `parallax_conformance` | `parallax_descriptor`, `parallax_fixture_db` |",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-conformance".to_owned(),
            dependency: "parallax-yaml-json".to_owned(),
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
        "| `parallax-conformance` | development-only | `parallax_conformance` | (none) | `parallax-case-runner`, `parallax-descriptor`, `parallax-yaml-json` |",
        "| `parallax-conformance` | development-only | `parallax_conformance` | (none) | `parallax-case-runner`, `parallax-descriptor`, `parallax-macros`, `parallax-yaml-json` |",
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
        "`serde`, `uuid` | `parallax-core`, `parallax-macros` |",
        "`serde`, `uuid` | `parallax-core` |",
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
fn a_manifest_within_its_allowance_still_fails_a_row_naming_more() {
    let mut repository = Fixture::repository();
    repository.undepend("parallax", "parallax-macros");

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
    repository.depend("parallax", "parallax-macros", Some("dev"));
    assert_eq!(repository.violations(), []);

    repository.undepend("parallax", "parallax-macros");
    repository.depend("parallax", "parallax-macros", Some("dev"));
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
fn an_external_row_edited_alone_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| `proc-macro2`, `pulldown-cmark`, `serde`, `serde_json`, `syn`, `toml` |",
        "| `proc-macro2`, `pulldown-cmark`, `serde`, `serde_json`, `syn` |",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ExternalDependencies {
            artifact: "xtask".to_owned(),
            declared: names(&[
                "proc-macro2",
                "pulldown-cmark",
                "serde",
                "serde_json",
                "syn"
            ]),
            manifest: names(&[
                "proc-macro2",
                "pulldown-cmark",
                "serde",
                "serde_json",
                "syn",
                "toml",
            ]),
        }]
    );
}

#[test]
fn a_build_dependency_is_no_external_runtime_dependency() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-core", "cc", Some("build"));

    assert_eq!(repository.violations(), []);
}

#[test]
fn an_external_package_no_row_lists_fails() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-core", "regex", None);
    repository.depend("parallax-core", "insta", Some("dev"));

    assert_eq!(
        repository.violations(),
        [Violation::ExternalDependencies {
            artifact: "parallax-core".to_owned(),
            declared: names(&CORE_EXTERNALS),
            manifest: names(&["jiff", "regex", "rust_decimal", "serde", "sha2", "uuid"]),
        }]
    );
}

#[test]
fn a_dependency_is_a_workspace_crate_by_its_path_not_its_name() {
    let mut repository = Fixture::repository();
    repository.package_mut("parallax-core")["dependencies"] = json!([
        {"name": "parallax-postgres", "kind": null, "path": null},
        {"name": "vendored", "kind": "dev", "path": "/elsewhere/vendored"},
    ]);

    assert_eq!(
        repository.violations(),
        [
            Violation::UnknownPathDependency {
                package: "parallax-core".to_owned(),
                dependency: "vendored".to_owned(),
            },
            Violation::ExternalDependencies {
                artifact: "parallax-core".to_owned(),
                declared: names(&CORE_EXTERNALS),
                manifest: names(&["parallax-postgres"]),
            },
        ]
    );
}

#[test]
fn a_scope_follows_the_library_name_source_imports() {
    let mut repository = Fixture::repository();
    repository.package_mut("parallax-core")["targets"] = json!([target(
        "parallax_runtime",
        "lib",
        "crates/parallax-core/src/lib.rs"
    )]);

    let violations = repository.violations();

    assert!(
        violations.contains(&Violation::UndeclaredScope {
            package: "parallax-core".to_owned(),
            scope: scope("parallax_runtime"),
        }),
        "{violations:?}"
    );
}

#[test]
fn a_canonical_module_without_a_row_fails() {
    let mut repository = Fixture::repository();
    for surface in ["parallax-test-api-db", "parallax-test-api-dbfree"] {
        repository.undepend(surface, "parallax-case-runner");
    }
    replace_once(
        &mut repository.page,
        "| `m-api-conformance` | `parallax_test_api` |\n",
        "",
    );

    assert_eq!(
        repository.violations(),
        [Violation::UnmappedModule {
            module: "m-api-conformance".to_owned()
        }]
    );
}

#[test]
fn a_scope_without_its_explicit_empty_grant_is_refused() {
    let mut repository = Fixture::repository();
    replace_once(&mut repository.page, "| `parallax_macros` | (none) |\n", "");

    assert!(repository.inputs().is_err());
}

#[test]
fn a_child_of_a_planned_crate_owning_no_module_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| `parallax_macros` | (none) |\n",
        "| `parallax_macros` | (none) |\n| `parallax_evolution::support` | (none) |\n",
    );
    replace_once(
        &mut repository.page,
        "| Import policy |\n|---|---|---|\n",
        "| Import policy |\n|---|---|---|\n| `parallax_evolution::support` | `parallax_evolution` | ordinary |\n",
    );

    assert_eq!(
        repository.violations(),
        [Violation::MissingScope {
            scope: scope("parallax_evolution::support")
        }]
    );
}

#[test]
fn a_restricted_package_outside_its_grantees_fails() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-core", "tokio-postgres", None);

    assert_eq!(
        repository.violations(),
        [
            Violation::RestrictedDependency {
                package: "parallax-core".to_owned(),
                external: "tokio_postgres".to_owned(),
            },
            Violation::ExternalDependencies {
                artifact: "parallax-core".to_owned(),
                declared: names(&CORE_EXTERNALS),
                manifest: names(&[
                    "jiff",
                    "rust_decimal",
                    "serde",
                    "sha2",
                    "tokio-postgres",
                    "uuid",
                ]),
            },
        ]
    );
}

#[test]
fn the_adapter_s_tls_packages_are_granted_to_no_other_scope() {
    for package in ["rustls", "tokio-postgres-rustls"] {
        let mut repository = Fixture::repository();
        repository.depend("parallax-fixture-db", package, None);

        assert_eq!(
            repository.violations(),
            [Violation::RestrictedDependency {
                package: "parallax-fixture-db".to_owned(),
                external: package.replace('-', "_"),
            }]
        );
    }
}

#[test]
fn a_restricted_grant_withdrawn_alone_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| `tokio_postgres` | `parallax_fixture_db`, `parallax_postgres` |",
        "| `tokio_postgres` | `parallax_postgres` |",
    );

    assert_eq!(
        repository.violations(),
        [Violation::RestrictedDependency {
            package: "parallax-fixture-db".to_owned(),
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
    repository.undepend("parallax", "parallax-macros");
    replace_once(
        &mut repository.page,
        "`serde`, `uuid` | `parallax-core`, `parallax-macros` |",
        "`serde`, `uuid` | `parallax-core` |",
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
    replace_once(&mut repository.page, "\"m-model-evolution\",", "");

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
    replace_once(&mut repository.page, "\"m-predicate-write\", ", "");
    replace_once(
        &mut repository.page,
        "| `m-execution-authority` | `parallax_core::execution_authority` |",
        "| `m-execution-authority` | `parallax_core` |",
    );
    for row in [
        "| `parallax_core::execution_authority` | (none) |\n",
        "| `parallax_core::execution_authority` | `parallax_core` | ordinary |\n",
    ] {
        replace_once(&mut repository.page, row, "");
    }

    assert_eq!(
        repository.violations(),
        [
            Violation::SharedClaimedScope {
                scope: scope("parallax_core"),
                modules: vec![
                    "m-execution-authority".to_owned(),
                    "m-predicate-write".to_owned(),
                ],
            },
            Violation::ClaimedModuleOutsideChild {
                module: "m-execution-authority".to_owned(),
                scope: scope("parallax_core"),
            },
            Violation::ClaimedModuleOutsideChild {
                module: "m-predicate-write".to_owned(),
                scope: scope("parallax_core"),
            },
        ]
    );
}

#[test]
fn the_execution_authority_reaches_the_crate_root_and_no_sibling() {
    let authority = PathBuf::from("crates/parallax-core/src/execution_authority.rs");
    let mut repository = Fixture::repository();
    let source = repository.sources.get_mut(&authority).expect("the source");
    let imports = "use crate::execution::DatabaseRuntime;\nuse crate::sql::Dialect;\n";
    source.insert_str(0, imports);

    let targets: Vec<_> = repository
        .violations()
        .into_iter()
        .map(|violation| match violation {
            Violation::UngrantedPath {
                file,
                scope: child,
                target,
                ..
            } if file == authority && child == scope("parallax_core::execution_authority") => {
                target
            }
            other => panic!("{other:?}"),
        })
        .collect();

    assert_eq!(
        targets,
        [
            scope("parallax_core::execution"),
            scope("parallax_core::sql")
        ]
    );
}

#[test]
fn a_prerequisite_outside_the_claim_is_never_claimed() {
    let repository = Fixture::repository();
    assert!(
        repository
            .page
            .contains("| `m-db-port` | `parallax_core` |")
    );
    assert!(!repository.page.contains("\"m-db-port\""));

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
        "| `m-db-port` | `parallax_core` |",
        "| `m-db-port` | `parallax_core` |\n| `m-renamed` | `parallax_core` |",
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
    repository.package_mut("parallax-core")["targets"] = json!([
        target("parallax_core", "lib", "crates/parallax-core/src/lib.rs"),
        target(
            "behaviour",
            "test",
            "crates/parallax-core/tests/behaviour.rs"
        ),
        target("demo", "example", "crates/parallax-core/examples/demo.rs"),
    ]);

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

#[test]
fn a_test_package_reaching_another_class_fixture_fails() {
    let mut repository = Fixture::repository();
    repository.depend(
        "parallax-test-dialect-dbfree",
        "parallax-fixture-db",
        Some("dev"),
    );

    assert_eq!(
        repository.violations(),
        [
            Violation::ForbiddenDependency {
                package: "parallax-test-dialect-dbfree".to_owned(),
                dependency: "parallax-fixture-db".to_owned(),
                scope: scope("parallax_test_dialect"),
            },
            Violation::FixtureDependencies {
                package: "parallax-test-dialect-dbfree".to_owned(),
                expected: names(&[]),
                actual: names(&["parallax-fixture-db"]),
            },
        ]
    );
}

#[test]
fn a_test_package_without_its_class_fixture_fails() {
    let mut repository = Fixture::repository();
    repository.undepend("parallax-test-provider-contract-db", "parallax-fixture-db");

    assert_eq!(
        repository.violations(),
        [Violation::FixtureDependencies {
            package: "parallax-test-provider-contract-db".to_owned(),
            expected: names(&["parallax-fixture-db"]),
            actual: names(&[]),
        }]
    );
}

#[test]
fn a_test_package_is_held_to_its_surface_scope() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-test-api-dbfree", "parallax-core", Some("dev"));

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
fn the_api_surface_never_reaches_the_adapter() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-test-api-db", "parallax-conformance", Some("dev"));

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-test-api-db".to_owned(),
            dependency: "parallax-conformance".to_owned(),
            scope: scope("parallax_test_api"),
        }]
    );
}

#[test]
fn the_case_runner_is_reached_by_its_module_s_edges_alone_and_reaches_no_adapter() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-case-runner", "parallax-conformance", Some("dev"));
    replace_once(
        &mut repository.graph,
        "m-conformance-adapter --> m-case-format\n",
        "m-conformance-adapter --> m-core\n",
    );

    assert_eq!(
        repository.violations(),
        [
            Violation::ForbiddenDependency {
                package: "parallax-case-runner".to_owned(),
                dependency: "parallax-conformance".to_owned(),
                scope: scope("parallax_case_runner"),
            },
            Violation::ForbiddenDependency {
                package: "parallax-conformance".to_owned(),
                dependency: "parallax-case-runner".to_owned(),
                scope: scope("parallax_conformance"),
            },
        ]
    );
}

#[test]
fn a_test_surface_without_its_row_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| `parallax_test_distribution` | `xtask` |\n",
        "",
    );

    assert_eq!(
        repository.violations(),
        [
            Violation::UndeclaredScope {
                package: "parallax-test-distribution-dbfree".to_owned(),
                scope: scope("parallax_test_distribution"),
            },
            Violation::ForbiddenDependency {
                package: "parallax-test-distribution-dbfree".to_owned(),
                dependency: "xtask".to_owned(),
                scope: scope("parallax_test_distribution"),
            },
        ]
    );
}

#[test]
fn a_fixture_crate_is_held_to_its_row() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-fixture-db", "parallax", None);

    assert_eq!(
        repository.violations(),
        [Violation::ForbiddenDependency {
            package: "parallax-fixture-db".to_owned(),
            dependency: "parallax".to_owned(),
            scope: scope("parallax_fixture_db"),
        }]
    );
}

#[test]
fn a_fixture_crate_without_its_row_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| `parallax_fixture_db` | `parallax_core`, `parallax_postgres` |\n",
        "",
    );
    replace_once(
        &mut repository.page,
        "| `parallax_core`, `parallax_fixture_db`, `parallax_postgres` |",
        "| `parallax_core`, `parallax_postgres` |",
    );
    replace_once(
        &mut repository.page,
        "| `parallax`, `parallax_descriptor`, `parallax_fixture_db`, `parallax_lifecycle_recorder`, `parallax_postgres`, `parallax_telemetry`, `parallax_telemetry_capture`, `parallax_yaml_json` |",
        "| `parallax`, `parallax_descriptor`, `parallax_lifecycle_recorder`, `parallax_postgres`, `parallax_telemetry`, `parallax_telemetry_capture`, `parallax_yaml_json` |",
    );
    replace_once(
        &mut repository.page,
        "| `parallax_conformance` | `parallax_descriptor`, `parallax_fixture_db`, `parallax_yaml_json` |",
        "| `parallax_conformance` | `parallax_descriptor`, `parallax_yaml_json` |",
    );
    replace_once(
        &mut repository.page,
        "| `parallax_case_runner` | `parallax`, `parallax_core`, `parallax_descriptor`, `parallax_fixture_db`, `parallax_lifecycle_recorder`, `parallax_postgres`, `parallax_yaml_json` |",
        "| `parallax_case_runner` | `parallax`, `parallax_core`, `parallax_descriptor`, `parallax_lifecycle_recorder`, `parallax_postgres`, `parallax_yaml_json` |",
    );
    replace_once(
        &mut repository.page,
        "| `parallax_case_runner`, `parallax_conformance`, `parallax_core`, `parallax_descriptor`, `parallax_fixture_db`, `parallax_postgres`, `parallax_yaml_json` |",
        "| `parallax_case_runner`, `parallax_conformance`, `parallax_core`, `parallax_descriptor`, `parallax_postgres`, `parallax_yaml_json` |",
    );
    replace_once(
        &mut repository.page,
        "| `tokio_postgres` | `parallax_fixture_db`, `parallax_postgres` |",
        "| `tokio_postgres` | `parallax_postgres` |",
    );

    let violations = repository.violations();

    for expected in [
        Violation::UndeclaredScope {
            package: "parallax-fixture-db".to_owned(),
            scope: scope("parallax_fixture_db"),
        },
        Violation::ForbiddenDependency {
            package: "parallax-test-provider-contract-db".to_owned(),
            dependency: "parallax-fixture-db".to_owned(),
            scope: scope("parallax_test_provider_contract"),
        },
        Violation::ForbiddenDependency {
            package: "parallax-test-api-db".to_owned(),
            dependency: "parallax-fixture-db".to_owned(),
            scope: scope("parallax_test_api"),
        },
        Violation::ForbiddenDependency {
            package: "parallax-case-runner".to_owned(),
            dependency: "parallax-fixture-db".to_owned(),
            scope: scope("parallax_case_runner"),
        },
        Violation::ForbiddenDependency {
            package: "parallax-conformance".to_owned(),
            dependency: "parallax-fixture-db".to_owned(),
            scope: scope("parallax_conformance"),
        },
    ] {
        assert!(
            violations.contains(&expected),
            "{expected:?} in {violations:?}"
        );
    }
}

#[test]
fn a_test_package_depending_on_another_test_package_fails() {
    let mut repository = Fixture::repository();
    repository.depend(
        "parallax-test-unit-dbfree",
        "parallax-test-dialect-dbfree",
        Some("dev"),
    );

    assert_eq!(
        repository.violations(),
        [Violation::TestRootDependency {
            package: "parallax-test-unit-dbfree".to_owned(),
            dependency: "parallax-test-dialect-dbfree".to_owned(),
        }]
    );
}

#[test]
fn a_crate_depending_on_a_fixture_crate_without_a_grant_fails() {
    let mut repository = Fixture::repository();
    repository.depend("parallax-core", "parallax-fixture-db", None);
    replace_once(
        &mut repository.page,
        "| `parallax_core` | `jiff`, `rust_decimal`, `serde`, `sha2`, `uuid` | (none) |",
        "| `parallax_core` | `jiff`, `rust_decimal`, `serde`, `sha2`, `uuid` | `parallax-fixture-db` |",
    );

    assert_eq!(
        repository.violations(),
        [
            Violation::ForbiddenDependency {
                package: "parallax-core".to_owned(),
                dependency: "parallax-fixture-db".to_owned(),
                scope: scope("parallax_core"),
            },
            Violation::ArtifactDependencies {
                artifact: "parallax-core".to_owned(),
                declared: names(&["parallax-fixture-db"]),
                manifest: names(&[]),
            },
        ]
    );
}

#[test]
fn a_profile_filter_the_fixtures_do_not_derive_fails() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.nextest,
        "'not package(/^parallax-(fixture|test-.+)-db$/)'",
        "'not rdeps(parallax-fixture-db)'",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ProfileFilter {
            class: "dbfree".to_owned(),
            expected: "not package(/^parallax-(fixture|test-.+)-db$/)".to_owned(),
            actual: Some("not rdeps(parallax-fixture-db)".to_owned()),
        }]
    );
}

#[test]
fn a_profile_without_its_fixture_crate_fails() {
    let mut repository = Fixture::repository();
    repository.nextest.push_str(
        "[profile.cost]\ndefault-filter = 'package(/^parallax-(fixture|test-.+)-cost$/)'\n",
    );

    assert_eq!(
        repository.violations(),
        [Violation::ProfileWithoutFixture {
            class: "cost".to_owned()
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
fn the_resource_free_filter_excludes_every_class() {
    assert_eq!(super::resource_free_filter(&[]), "all()");
    assert_eq!(
        super::resource_free_filter(&["db"]),
        "not package(/^parallax-(fixture|test-.+)-db$/)"
    );
    assert_eq!(
        super::resource_free_filter(&["cost", "db"]),
        "not (package(/^parallax-(fixture|test-.+)-cost$/) | package(/^parallax-(fixture|test-.+)-db$/))"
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

fn engine_page(unclaimed: &str) -> String {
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
| `engine::edit` | (none) |
| `engine::sql` | (none) |
| `engine::wire` | (none) |
| `xtask` | (none) |

| Restricted external package | Granted enforcement scopes |
|---|---|

| Child enforcement scope | Parent enforcement scope | Import policy |
|---|---|---|
| `engine::edit` | `engine` | ordinary |
| `engine::sql` | `engine` | ordinary |
| `engine::wire` | `engine` | ordinary |

## 8. Artifacts

| Artifact/package | External runtime dependencies | Depends on artifacts |
|---|---|---|
| `engine` | (none) | (none) |
| `app` | (none) | `engine` |
| `xtask` | (none) | (none) |
"
    )
}

/// A workspace whose `engine` crate holds three child scopes.
fn engine() -> Fixture {
    let source = |path: &str, text: &str| (PathBuf::from(path), text.to_owned());
    let packages = [
        package("engine", "crates/engine", &[]),
        package("app", "crates/app", &[("engine", None)]),
        package("xtask", "xtask", &[]),
    ];
    Fixture {
        metadata: serde_json::from_str(&metadata_of(&packages, &json!({"test-root": "tests"})))
            .expect("a document"),
        page: engine_page(BASELINE_UNCLAIMED),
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

/// `engine` with `child`, which owns no module, nested in `engine::wire` and
/// held by the file `crates/engine/src/wire/<last segment>.rs`.
fn with_nested_child(mut engine: Fixture, child: &str) -> Fixture {
    replace_once(
        &mut engine.page,
        "| `engine::wire` | (none) |\n",
        &format!("| `engine::wire` | (none) |\n| `{child}` | (none) |\n"),
    );
    replace_once(
        &mut engine.page,
        "| `engine::wire` | `engine` | ordinary |\n",
        &format!(
            "| `engine::wire` | `engine` | ordinary |\n| `{child}` | `engine::wire` | ordinary |\n"
        ),
    );
    let file = child.rsplit("::").next().expect("a segment");
    engine.sources.insert(
        PathBuf::from(format!("crates/engine/src/wire/{file}.rs")),
        String::new(),
    );
    engine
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
    replace_once(
        &mut engine.page,
        "| `engine::sql` | (none) |",
        "| `engine::sql` | `engine::wire` |",
    );
    engine.sources.insert(
        PathBuf::from("crates/engine/src/sql/render.rs"),
        "use crate::wire::Codec;\n".to_owned(),
    );

    assert_eq!(engine.violations(), []);
}

#[test]
fn a_nested_scope_is_reached_only_through_an_allowance_naming_it() {
    let mut engine = with_nested_child(engine(), "engine::wire::frame");
    replace_once(
        &mut engine.page,
        "| `engine::sql` | (none) |",
        "| `engine::sql` | `engine::wire` |",
    );
    engine.sources.insert(
        PathBuf::from("crates/engine/src/wire/mod.rs"),
        "mod frame;\npub use crate::wire::frame::Frame;\n".to_owned(),
    );
    engine.sources.insert(
        PathBuf::from("crates/engine/src/sql/render.rs"),
        "use crate::wire::frame::Frame;\n".to_owned(),
    );

    assert_eq!(
        engine.violations(),
        [
            ungranted(
                "crates/engine/src/sql/render.rs",
                1,
                "wire::frame::Frame",
                "engine::sql",
                "engine::wire::frame"
            ),
            ungranted(
                "crates/engine/src/wire/mod.rs",
                2,
                "wire::frame::Frame",
                "engine::wire",
                "engine::wire::frame"
            ),
        ]
    );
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
        "mod render;\nuse crate::Root;\nuse crate::*;\n".to_owned(),
    );
    engine.sources.insert(
        PathBuf::from("crates/engine/src/wire/mod.rs"),
        "use crate::Root;\n".to_owned(),
    );

    assert_eq!(
        engine.violations(),
        [
            ungranted(
                "crates/engine/src/sql.rs",
                2,
                "Root",
                "engine::sql",
                "engine"
            ),
            ungranted("crates/engine/src/sql.rs", 3, "", "engine::sql", "engine"),
        ]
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

    engine.page = engine_page("\"m-core\"");

    assert_eq!(
        engine.violations(),
        [Violation::MissingScope {
            scope: scope("engine::wire")
        }]
    );
}

#[test]
fn a_missing_scope_is_not_planned_by_a_module_nested_scopes_own() {
    let mut engine = with_nested_child(engine(), "engine::wire::codec");
    engine
        .sources
        .remove(Path::new("crates/engine/src/wire/mod.rs"));
    engine
        .sources
        .remove(Path::new("crates/engine/src/wire/codec.rs"));
    engine.page = engine.page.replace(
        "| `m-wire` | `engine::wire` |",
        "| `m-wire` | `engine::wire::codec` |",
    );

    assert_eq!(
        engine.violations(),
        [Violation::MissingScope {
            scope: scope("engine::wire")
        }]
    );
}

#[test]
fn a_child_of_the_tool_is_found_by_the_source_loader() {
    let mut repository = Fixture::repository();
    replace_once(
        &mut repository.page,
        "| `xtask` | (none) |\n",
        "| `xtask` | (none) |\n| `xtask::topology` | (none) |\n",
    );
    replace_once(
        &mut repository.page,
        "| Child enforcement scope | Parent enforcement scope | Import policy |\n|---|---|---|\n",
        "| Child enforcement scope | Parent enforcement scope | Import policy |\n|---|---|---|\n| `xtask::topology` | `xtask` | ordinary |\n",
    );

    let violations = repository.violations();

    assert!(
        !violations.is_empty()
            && violations.iter().all(|violation| matches!(
                violation,
                Violation::UngrantedPath { file, scope: child, target, .. }
                    if file.starts_with("xtask/src/topology")
                        && *child == scope("xtask::topology")
                        && *target == scope("xtask")
            )),
        "{violations:?}"
    );
}

#[test]
fn a_child_of_a_test_surface_is_refused() {
    let mut engine = engine();
    replace_once(
        &mut engine.page,
        "| `xtask` | (none) |\n\n",
        "| `xtask` | (none) |\n| `parallax_test_api` | (none) |\n| `parallax_test_api::helpers` | (none) |\n\n",
    );
    replace_once(
        &mut engine.page,
        "| `engine::wire` | `engine` | ordinary |\n",
        "| `engine::wire` | `engine` | ordinary |\n| `parallax_test_api::helpers` | `parallax_test_api` | ordinary |\n",
    );
    engine.add("parallax-test-api-dbfree", "tests/api/dbfree", &[]);

    assert_eq!(
        engine.violations(),
        [Violation::ChildOfTestSurface {
            scope: scope("parallax_test_api::helpers")
        }]
    );
}

#[test]
fn a_child_file_that_is_no_rust_tokens_fails() {
    let mut engine = engine();
    engine.sources.insert(
        PathBuf::from("crates/engine/src/sql/render.rs"),
        "use crate::wire::Codec;\nlet s = \"unterminated;\n".to_owned(),
    );

    let violations = engine.violations();

    assert!(
        matches!(
            violations.as_slice(),
            [Violation::UnlexableSource { file, .. }] if file == Path::new("crates/engine/src/sql/render.rs")
        ),
        "{violations:?}"
    );
}

#[test]
fn a_claimed_module_left_in_a_crate_with_children_fails() {
    let mut engine = engine();
    engine.page = engine_page("\"m-wire\"");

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
    engine.package_mut("app")["dependencies"] = json!([]);
    engine.package_mut("engine")["dependencies"] = json!([{"name": "app", "kind": null}]);
    replace_once(
        &mut engine.page,
        "| `engine::sql` | (none) |",
        "| `engine::sql` | `app` |",
    );
    replace_once(
        &mut engine.page,
        "| `engine` | (none) | (none) |\n| `app` | (none) | `engine` |",
        "| `engine` | (none) | `app` |\n| `app` | (none) | (none) |",
    );

    assert_eq!(engine.violations(), []);
}
