//! What `check-topology` finds wrong with the workspace or its declarations.

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

use super::scope::Scope;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Violation {
    /// A member sits where no package belongs, or is misnamed for its place.
    Misplaced {
        package: String,
        directory: PathBuf,
        expected: Option<String>,
    },
    /// A member outside the test root keeps its own tests, benchmarks or
    /// examples.
    OwnTestTarget { package: String, kind: String },
    /// A test package's or fixture crate's class directory names no profile it
    /// may name.
    UnknownClass { package: String, class: String },
    /// A crate whose scope §7 does not declare.
    UndeclaredScope { package: String, scope: Scope },
    /// A declared scope with no crate, test package or module file, though a
    /// claimed module or no module at all depends on it existing.
    MissingScope { scope: Scope },
    /// A scope owning more than one claimed module.
    SharedClaimedScope { scope: Scope, modules: Vec<String> },
    /// A claimed module left in the crate-wide scope of a crate with a child
    /// scope.
    ClaimedModuleOutsideChild { module: String, scope: Scope },
    /// A module §7 maps that core's graph does not name.
    UnknownModule { module: String },
    /// A core edge from a mapped module to one §7 does not map.
    UnmappedEdgeTarget { module: String, target: String },
    /// A first-party dependency outside the allowed set of the member's scope.
    ForbiddenDependency {
        package: String,
        dependency: String,
        scope: Scope,
    },
    /// A restricted external package depended on by a scope not granted it.
    RestrictedDependency { package: String, external: String },
    /// An artifact whose first-party dependencies differ from its §8 row.
    ArtifactDependencies {
        artifact: String,
        declared: BTreeSet<String>,
        manifest: BTreeSet<String>,
    },
    /// A crate with no §8 row.
    UndeclaredArtifact { package: String },
    /// A §8 row naming no crate of the workspace.
    UnknownArtifact { artifact: String },
    /// A test package whose fixture dependencies disagree with its class.
    FixtureDependencies {
        package: String,
        expected: BTreeSet<String>,
        actual: BTreeSet<String>,
    },
    /// The resource-free class has no profile.
    MissingProfile { class: String },
    /// A profile of a resource class with no fixture crate to select it by.
    ProfileWithoutFixture { class: String },
    /// A profile whose default filter is not the one the fixture crates derive.
    ProfileFilter {
        class: String,
        expected: String,
        actual: Option<String>,
    },
    /// A `crate::` path in a child scope's file naming a scope it is not allowed.
    UngrantedPath {
        file: PathBuf,
        line: usize,
        path: String,
        scope: Scope,
        target: Scope,
    },
}

fn list(names: &BTreeSet<String>) -> String {
    if names.is_empty() {
        return "(none)".to_owned();
    }
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl fmt::Display for Violation {
    #[expect(
        clippy::too_many_lines,
        reason = "one flat arm per violation kind reads better than an arbitrary split"
    )]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Misplaced {
                package,
                directory,
                expected: None,
            } => write!(
                formatter,
                "package `{package}` sits at `{}`, where no package belongs",
                directory.display()
            ),
            Self::Misplaced {
                package,
                directory,
                expected: Some(expected),
            } => write!(
                formatter,
                "package `{package}` at `{}` must be named `{expected}`",
                directory.display()
            ),
            Self::OwnTestTarget { package, kind } => write!(
                formatter,
                "package `{package}` has a `{kind}` target of its own; tests belong to the test root or in the crate"
            ),
            Self::UnknownClass { package, class } => write!(
                formatter,
                "package `{package}` sits in the class directory `{class}`, which names no scheduling class it may"
            ),
            Self::UndeclaredScope { package, scope } => write!(
                formatter,
                "package `{package}` is the scope `{scope}`, which §7 does not declare"
            ),
            Self::MissingScope { scope } => write!(
                formatter,
                "`{scope}` is declared but does not exist; only a scope whose every module is unclaimed may be planned"
            ),
            Self::SharedClaimedScope { scope, modules } => write!(
                formatter,
                "`{scope}` owns the claimed modules {}; a scope owns at most one",
                modules.join(", ")
            ),
            Self::ClaimedModuleOutsideChild { module, scope } => write!(
                formatter,
                "the claimed module `{module}` stays in `{scope}`, whose crate has a child scope; every claimed module there needs one of its own"
            ),
            Self::UnknownModule { module } => {
                write!(
                    formatter,
                    "§7 maps `{module}`, which core's graph does not name"
                )
            }
            Self::UnmappedEdgeTarget { module, target } => write!(
                formatter,
                "core's edge `{module} --> {target}` reaches a module §7 does not map"
            ),
            Self::ForbiddenDependency {
                package,
                dependency,
                scope,
            } => write!(
                formatter,
                "package `{package}` depends on `{dependency}`, which the scope `{scope}` is not allowed"
            ),
            Self::RestrictedDependency { package, external } => write!(
                formatter,
                "package `{package}` depends on the restricted package `{external}` without a grant"
            ),
            Self::ArtifactDependencies {
                artifact,
                declared,
                manifest,
            } => write!(
                formatter,
                "`{artifact}` declares {} in its manifest but §8 lists {}",
                list(manifest),
                list(declared)
            ),
            Self::UndeclaredArtifact { package } => {
                write!(formatter, "package `{package}` has no §8 row")
            }
            Self::UnknownArtifact { artifact } => write!(
                formatter,
                "§8 lists `{artifact}`, which is no crate of the workspace"
            ),
            Self::FixtureDependencies {
                package,
                expected,
                actual,
            } => write!(
                formatter,
                "test package `{package}` depends on the fixture crates {} but its class needs {}",
                list(actual),
                list(expected)
            ),
            Self::MissingProfile { class } => {
                write!(
                    formatter,
                    "the nextest configuration defines no `{class}` profile"
                )
            }
            Self::ProfileWithoutFixture { class } => write!(
                formatter,
                "the `{class}` profile has no fixture crate to select its tests by"
            ),
            Self::ProfileFilter {
                class,
                expected,
                actual,
            } => write!(
                formatter,
                "the `{class}` profile's default filter is {} rather than `{expected}`",
                actual
                    .as_deref()
                    .map_or_else(|| "missing".to_owned(), |actual| format!("`{actual}`"))
            ),
            Self::UngrantedPath {
                file,
                line,
                path,
                scope,
                target,
            } => write!(
                formatter,
                "{}:{line}: `crate::{path}` reaches `{target}`, which `{scope}` is not allowed",
                file.display()
            ),
        }
    }
}
