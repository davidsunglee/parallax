//! Workspaces for tests, built from the document `cargo metadata` prints.

use serde_json::{Value, json};

use crate::workspace::Workspace;

pub(crate) const WORKSPACE_ROOT: &str = "/workspace";

/// One target of a package: its `kind` and its root source, which Cargo tests.
pub(crate) fn target(name: &str, kind: &str, root: &str) -> Value {
    json!({
        "name": name,
        "kind": [kind],
        "src_path": format!("{WORKSPACE_ROOT}/{root}"),
        "test": true,
    })
}

/// One package of `cargo metadata --no-deps` output: a library in
/// `directory`, depending on each `(name, kind)` of `dependencies`, where
/// `kind` is Cargo's `dev` or `build`, or `None` for a normal dependency.
pub(crate) fn package(name: &str, directory: &str, dependencies: &[(&str, Option<&str>)]) -> Value {
    json!({
        "name": name,
        "manifest_path": format!("{WORKSPACE_ROOT}/{directory}/Cargo.toml"),
        "rust_version": "1.100",
        "dependencies": dependencies
            .iter()
            .map(|(name, kind)| json!({"name": name, "kind": kind}))
            .collect::<Vec<_>>(),
        "targets": [target(&name.replace('-', "_"), "lib", &format!("{directory}/src/lib.rs"))],
    })
}

/// `cargo metadata --no-deps` output for `packages`, whose
/// `workspace.metadata.parallax` table is `parallax`.
pub(crate) fn metadata_of(packages: &[Value], parallax: &Value) -> String {
    json!({
        "packages": packages,
        "workspace_root": WORKSPACE_ROOT,
        "metadata": {"parallax": parallax},
    })
    .to_string()
}

/// `cargo metadata --no-deps` output for members given as `(name, directory)`,
/// whose `workspace.metadata.parallax` table is `parallax`.
pub(crate) fn metadata(members: &[(&str, &str)], parallax: &Value) -> String {
    let packages: Vec<Value> = members
        .iter()
        .map(|(name, directory)| package(name, directory, &[]))
        .collect();
    metadata_of(&packages, parallax)
}

/// A workspace of `members`, whose test root is `tests`.
pub(crate) fn workspace(members: &[(&str, &str)]) -> Workspace {
    Workspace::from_metadata(&metadata(members, &json!({"test-root": "tests"})))
        .expect("the metadata describes a workspace")
}

/// A workspace of `packages`, as [`package`] builds them, whose test root is
/// `tests`.
pub(crate) fn workspace_of(packages: &[Value]) -> Workspace {
    Workspace::from_metadata(&metadata_of(packages, &json!({"test-root": "tests"})))
        .expect("the metadata describes a workspace")
}
