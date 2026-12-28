//! The packages Cargo builds into an application, read from its metadata.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
    /// Cargo writes `null` where it resolved nothing.
    resolve: Option<Resolve>,
}

/// One package as Cargo describes it. A field its manifest leaves out is
/// `None`, except the version, for which Cargo writes `0.0.0`.
#[derive(Clone, Deserialize)]
pub(crate) struct Package {
    id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    source: Option<String>,
    pub(crate) license: Option<String>,
    pub(crate) repository: Option<String>,
    pub(crate) readme: Option<PathBuf>,
    pub(crate) manifest_path: PathBuf,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Edge>,
}

#[derive(Deserialize)]
struct Edge {
    pkg: String,
    dep_kinds: Vec<Declared>,
}

#[derive(Deserialize)]
struct Declared {
    /// `null` is a dependency of the package's own code.
    #[serde(deserialize_with = "stated")]
    kind: Option<Kind>,
}

#[derive(PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Dev,
    Build,
}

/// Reads a value that may be `null` and may not be missing.
fn stated<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    T::deserialize(deserializer)
}

impl Package {
    pub(crate) fn is_from_registry(&self) -> bool {
        self.source
            .as_deref()
            .is_some_and(|source| source.starts_with("registry+"))
    }

    /// The fields an application's tools read that the manifest leaves out.
    pub(crate) fn unstated(&self) -> Vec<&'static str> {
        [
            ("version", self.version != "0.0.0"),
            ("license", self.license.is_some()),
            ("repository", self.repository.is_some()),
            ("readme", self.readme.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, is_stated)| (!is_stated).then_some(field))
        .collect()
    }
}

/// Every package Cargo builds for the one application `metadata` describes,
/// beside the application: what it reaches through the dependencies of each
/// package's own code and of its build script.
///
/// # Errors
///
/// When the document is not one of Cargo's, describes no single application or
/// does not resolve it, or when the application depends on nothing.
pub(crate) fn closure(metadata: &str) -> Result<Vec<Package>, String> {
    let Metadata {
        packages,
        workspace_members,
        resolve,
    } = serde_json::from_str(metadata).map_err(|error| error.to_string())?;
    let [application] = workspace_members.as_slice() else {
        return Err(format!("{workspace_members:?} is no single application"));
    };
    let nodes: BTreeMap<String, Vec<Edge>> = resolve
        .ok_or("Cargo resolved no dependencies")?
        .nodes
        .into_iter()
        .map(|node| (node.id, node.deps))
        .collect();

    let mut reached = BTreeSet::new();
    let mut waiting = vec![application.as_str()];
    while let Some(id) = waiting.pop() {
        if !reached.insert(id) {
            continue;
        }
        for edge in nodes.get(id).ok_or(format!("`{id}` is not resolved"))? {
            if edge.dep_kinds.is_empty() {
                return Err(format!("`{id}` states no kind for `{}`", edge.pkg));
            }
            if edge
                .dep_kinds
                .iter()
                .any(|declared| declared.kind != Some(Kind::Dev))
            {
                waiting.push(&edge.pkg);
            }
        }
    }
    reached.remove(application.as_str());
    if reached.is_empty() {
        return Err(format!("`{application}` depends on nothing"));
    }

    let described: BTreeMap<&str, &Package> = packages
        .iter()
        .map(|package| (package.id.as_str(), package))
        .collect();
    reached
        .into_iter()
        .map(|id| {
            described
                .get(id)
                .map(|package| (*package).clone())
                .ok_or(format!("`{id}` is not described"))
        })
        .collect()
}
