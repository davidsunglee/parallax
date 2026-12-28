//! What an application outside the workspace is given for the crates it names.

mod application;
mod closure;
/// The reader the usage guide's own rendering uses.
#[path = "../../../../xtask/src/guide/regions.rs"]
mod regions;

use std::collections::BTreeSet;
use std::fs;

use serde_json::{Value, json};

use application::{Application, workspace};
use closure::{Package, closure};
use regions::regions;

/// The external packages that only an optional crate brings: the driver, and
/// what telemetry reports to and descriptors are read with.
const OPTIONAL: [&str; 7] = [
    "metrics",
    "regex",
    "rustls",
    "saphyr-parser",
    "tokio-postgres",
    "tokio-postgres-rustls",
    "tracing",
];

/// The crates a release holds. Each production crate has a public API listing,
/// and `just rust-check-public-api` holds the listings to those crates.
fn packaged() -> BTreeSet<String> {
    fs::read_dir(workspace().join("public-api"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "txt"))
        .map(|listing| listing.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect()
}

fn from_workspace<'c>(crates: impl IntoIterator<Item = &'c str>) -> Vec<String> {
    let directory = workspace().join("crates");
    crates
        .into_iter()
        .map(|name| format!("{name} = {{ path = {:?} }}", directory.join(name)))
        .collect()
}

fn installed(dependencies: &[String]) -> Vec<Package> {
    let application = Application::new(dependencies, "fn main() {}");
    closure(&application.metadata()).unwrap()
}

/// The packages of `installed` that an installation selects: each one that is
/// no registry's, whatever its name, and each optional one.
fn selected(installed: &[Package]) -> BTreeSet<&str> {
    installed
        .iter()
        .filter(|package| !package.is_from_registry() || OPTIONAL.contains(&&*package.name))
        .map(|package| &*package.name)
        .collect()
}

#[test]
fn an_installation_holds_only_what_it_selects() {
    for (crates, expected) in [
        (vec!["parallax-core"], vec!["parallax-core"]),
        (
            vec!["parallax"],
            vec!["parallax", "parallax-core", "parallax-macros"],
        ),
        (
            vec!["parallax", "parallax-postgres"],
            vec![
                "parallax",
                "parallax-core",
                "parallax-macros",
                "parallax-postgres",
                "rustls",
                "tokio-postgres",
                "tokio-postgres-rustls",
            ],
        ),
    ] {
        let installed = installed(&from_workspace(crates.iter().copied()));

        assert_eq!(
            selected(&installed),
            BTreeSet::from_iter(expected),
            "{crates:?}"
        );
    }
}

#[test]
fn what_an_installation_does_not_select_is_seen() {
    for (leaked, mut dependencies) in [
        ("tokio-postgres", vec!["tokio-postgres = \"*\"".to_owned()]),
        ("metrics", from_workspace(["parallax-telemetry"])),
        (
            "parallax-case-runner",
            from_workspace(["parallax-conformance"]),
        ),
    ] {
        dependencies.extend(from_workspace(["parallax-core"]));
        let installed = installed(&dependencies);

        assert!(selected(&installed).contains(leaked), "{leaked}");
    }
}

#[test]
fn every_packaged_crate_states_the_release_it_belongs_to() {
    let packaged = packaged();
    let installed = installed(&from_workspace(packaged.iter().map(String::as_str)));

    let expected = packaged
        .iter()
        .map(String::as_str)
        .chain(OPTIONAL)
        .collect();
    assert_eq!(selected(&installed), expected);
    let crates: Vec<&Package> = installed
        .iter()
        .filter(|package| !package.is_from_registry())
        .collect();
    for package in &crates {
        assert_eq!(package.unstated(), [""; 0], "{}", package.name);
    }
    let releases: BTreeSet<_> = crates
        .iter()
        .map(|package| {
            let directory = package.manifest_path.parent().unwrap();
            let readme = directory.join(package.readme.as_ref().unwrap());
            assert!(readme.is_file(), "{}", readme.display());
            (
                &package.version,
                &package.license,
                &package.repository,
                readme.canonicalize().unwrap(),
            )
        })
        .collect();
    assert_eq!(releases.len(), 1, "{releases:?}");
}

#[test]
fn the_first_application_of_the_guide_builds() {
    let source = workspace().join("tests/api/db/tests/guide.rs");
    let program = regions(&fs::read_to_string(source).unwrap())
        .unwrap()
        .into_iter()
        .find(|region| region.id == "first-read")
        .unwrap();
    let mut dependencies = from_workspace(["parallax", "parallax-postgres"]);
    dependencies.push(
        "tokio = { version = \"1\", features = [\"macros\", \"rt-multi-thread\"] }".to_owned(),
    );

    Application::new(&dependencies, &program.code).build(&workspace().join("target/distribution"));
}

fn metadata() -> Value {
    let package = |name: &str| {
        json!({
            "id": name,
            "name": name,
            "version": "1.2.3",
            "source": null,
            "license": "MIT",
            "repository": "https://example.com",
            "readme": "README.md",
            "manifest_path": format!("/{name}/Cargo.toml"),
        })
    };
    let node = |name: &str, dependencies: &[(&str, Value)]| {
        let edges: Vec<Value> = dependencies
            .iter()
            .map(|(on, kind)| json!({"pkg": on, "dep_kinds": [{"kind": kind}]}))
            .collect();
        json!({"id": name, "deps": edges})
    };
    let names = ["app", "library", "script", "check", "stranger"];
    json!({
        "packages": names.map(package),
        "workspace_members": ["app"],
        "resolve": {"nodes": [
            node("app", &[("library", Value::Null)]),
            node("library", &[("script", json!("build")), ("check", json!("dev"))]),
            node("script", &[]),
            node("check", &[]),
            node("stranger", &[("check", Value::Null)]),
        ]},
    })
}

#[test]
fn a_closure_follows_the_dependencies_an_application_is_built_from() {
    let closure = closure(&metadata().to_string()).unwrap();

    let names: BTreeSet<&str> = closure.iter().map(|package| &*package.name).collect();
    assert_eq!(names, BTreeSet::from(["library", "script"]));
}

#[test]
fn a_graph_that_shows_no_whole_application_is_refused() {
    for (at, value, reason) in [
        ("/workspace_members", json!([]), "is no single application"),
        (
            "/workspace_members",
            json!(["app", "library"]),
            "is no single application",
        ),
        (
            "/workspace_members",
            json!(["absent"]),
            "`absent` is not resolved",
        ),
        ("/resolve", Value::Null, "Cargo resolved no dependencies"),
        (
            "/resolve/nodes/0/deps",
            json!([]),
            "`app` depends on nothing",
        ),
        (
            "/resolve/nodes/0/deps/0/dep_kinds",
            json!([]),
            "states no kind",
        ),
        (
            "/resolve/nodes/0/deps/0/dep_kinds/0",
            json!({}),
            "missing field `kind`",
        ),
        (
            "/resolve/nodes/0/deps/0/dep_kinds/0/kind",
            json!("test"),
            "unknown variant `test`",
        ),
        (
            "/resolve/nodes/1/id",
            json!("other"),
            "`library` is not resolved",
        ),
        (
            "/packages/1/id",
            json!("other"),
            "`library` is not described",
        ),
    ] {
        let mut metadata = metadata();
        *metadata.pointer_mut(at).unwrap() = value;

        let refusal = closure(&metadata.to_string()).err().unwrap_or_default();

        assert!(refusal.contains(reason), "{at}: {refusal:?}");
    }
}

#[test]
fn a_field_a_manifest_leaves_out_is_unstated() {
    for (field, absent) in [
        ("version", json!("0.0.0")),
        ("license", Value::Null),
        ("repository", Value::Null),
        ("readme", Value::Null),
    ] {
        let mut metadata = metadata();
        let packages = metadata["packages"].as_array_mut().unwrap();
        let library = packages
            .iter_mut()
            .find(|package| package["name"] == "library");
        library.unwrap()[field] = absent;

        let closure = closure(&metadata.to_string()).unwrap();

        let library = closure.iter().find(|package| package.name == "library");
        assert_eq!(library.unwrap().unstated(), [field]);
    }
}
