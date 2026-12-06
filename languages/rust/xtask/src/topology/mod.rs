//! `check-topology`: the workspace Cargo describes against the binding page's
//! §7 and §8 declarations and core's module graph.
//!
//! It reads the binding page, core's module graph and slice claims, the
//! nextest catalog and Cargo's metadata itself and shares no code with the reference harness, so
//! the declarations and the manifests stay independently checked.

mod catalog;
mod claim;
mod declarations;
mod graph;
mod markdown;
mod paths;
mod scope;
mod violation;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::layout::{self, Placement, RESOURCE_FREE_CLASS};
use crate::workspace::{Dependency, Member, Workspace};

use catalog::Catalog;
use declarations::Declarations;
use graph::CoreGraph;
use scope::Scope;
pub(crate) use violation::Violation;

/// The binding page, relative to the workspace root.
const BINDING_PAGE: &str = "spec/rust.md";
/// Core's module graph, relative to the workspace root.
const CORE_GRAPH: &str = "../../core/spec/modules.md";
/// Core's canonical slice claims, relative to the workspace root.
const SLICES: &str = "../../core/spec/slices.md";
/// The scheduling-class catalog, relative to the workspace root.
const NEXTEST_CONFIGURATION: &str = ".config/nextest.toml";

/// An input that cannot be read as the declaration it must be.
#[derive(Debug, PartialEq, Eq)]
pub struct InputError(String);

impl InputError {
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Self(reason.into())
    }
}

impl fmt::Display for InputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for InputError {}

/// Everything the check compares.
pub(crate) struct Inputs {
    workspace: Workspace,
    declarations: Declarations,
    graph: CoreGraph,
    /// The modules of the canonical claim the binding names.
    canonical: BTreeSet<String>,
    catalog: Catalog,
    /// Each Rust source of a crate holding a child scope, keyed by its path
    /// relative to the workspace root.
    sources: BTreeMap<PathBuf, String>,
}

fn read(root: &Path, relative: &str) -> Result<String, Box<dyn Error>> {
    fs::read_to_string(root.join(relative))
        .map_err(|error| format!("cannot read {relative}: {error}").into())
}

fn rust_sources(root: &Path, directory: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    fs::read_dir(root.join(directory))?
        .map(|entry| {
            let entry = entry?;
            let relative = directory.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                rust_sources(root, &relative)
            } else if relative
                .extension()
                .is_some_and(|extension| extension == "rs")
            {
                Ok(vec![(relative, fs::read_to_string(entry.path())?)])
            } else {
                Ok(Vec::new())
            }
        })
        .collect::<io::Result<Vec<_>>>()
        .map(|nested| nested.into_iter().flatten().collect())
}

impl Inputs {
    /// The inputs of the workspace enclosing the current directory.
    pub(crate) fn load() -> Result<Self, Box<dyn Error>> {
        let workspace = Workspace::load()?;
        let root = workspace.root().to_path_buf();
        let page = read(&root, BINDING_PAGE)?;
        let declarations = Declarations::parse(&page)?;
        let sources = workspace
            .members()
            .iter()
            .filter(|member| layout::placement(member, workspace.test_root()) == Placement::Crate)
            .filter(|member| {
                declarations
                    .children_of(&crate_scope_of(member))
                    .next()
                    .is_some()
            })
            .map(|member| rust_sources(&root, &member.directory().join("src")))
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(Self::new(
            workspace,
            &page,
            &read(&root, CORE_GRAPH)?,
            &read(&root, SLICES)?,
            &read(&root, NEXTEST_CONFIGURATION)?,
            sources,
        )?)
    }

    /// The inputs made of `workspace`, the binding page `page`, core's module
    /// graph document `graph` and slice claims `slices`, the nextest
    /// configuration `nextest` and the child scopes' `sources`.
    pub(crate) fn new(
        workspace: Workspace,
        page: &str,
        graph: &str,
        slices: &str,
        nextest: &str,
        sources: BTreeMap<PathBuf, String>,
    ) -> Result<Self, InputError> {
        let declarations = Declarations::parse(page)?;
        Ok(Self {
            workspace,
            canonical: claim::canonical_modules(slices, &declarations.slice)?,
            declarations,
            graph: CoreGraph::parse(graph)?,
            catalog: Catalog::parse(nextest)?,
            sources,
        })
    }
}

fn crate_scope_of(member: &Member) -> Scope {
    Scope::of_crate(&member.name().replace('-', "_"))
}

/// The filter the resource-free class derives from the fixture crates: every
/// test reaching none of them.
fn resource_free_filter(fixtures: &[&str]) -> String {
    let reaches: Vec<String> = fixtures
        .iter()
        .map(|name| format!("rdeps({name})"))
        .collect();
    match reaches.as_slice() {
        [] => "all()".to_owned(),
        [one] => format!("not {one}"),
        many => format!("not ({})", many.join(" | ")),
    }
}

/// The module path a source file at `relative`, under its crate's `src/`,
/// holds.
fn module_path(relative: &Path) -> Vec<String> {
    let mut segments: Vec<String> = relative
        .with_extension("")
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    if matches!(segments.last().map(String::as_str), Some("mod"))
        || (segments.len() == 1 && matches!(segments[0].as_str(), "lib" | "main"))
    {
        segments.pop();
    }
    segments
}

/// One member with what its place and name make it.
struct Placed<'i> {
    member: &'i Member,
    placement: Placement<'i>,
    scope: Option<Scope>,
}

/// The comparison over one set of inputs.
struct Check<'i> {
    inputs: &'i Inputs,
    placed: Vec<Placed<'i>>,
    declared_crates: BTreeSet<Scope>,
}

impl<'i> Check<'i> {
    fn new(inputs: &'i Inputs) -> Self {
        let declarations = &inputs.declarations;
        let declared_crates: BTreeSet<Scope> = declarations
            .scopes()
            .into_iter()
            .map(Scope::crate_scope)
            .collect();
        let placed = inputs
            .workspace
            .members()
            .iter()
            .map(|member| {
                let placement = layout::placement(member, inputs.workspace.test_root());
                let scope = match placement {
                    Placement::Crate | Placement::Tool => Some(crate_scope_of(member)),
                    Placement::Test { surface, .. } => {
                        Some(Scope::of_crate(&format!("parallax_test_{surface}")))
                            .filter(|scope| declared_crates.contains(scope))
                    }
                    Placement::Fixture { .. } | Placement::Elsewhere => None,
                };
                Placed {
                    member,
                    placement,
                    scope,
                }
            })
            .collect();
        Self {
            inputs,
            placed,
            declared_crates,
        }
    }

    fn declarations(&self) -> &'i Declarations {
        &self.inputs.declarations
    }

    /// Whether the canonical claim lists `module` and the binding has not left
    /// it unclaimed. A prerequisite outside the claim is never claimed.
    fn is_claimed(&self, module: &str) -> bool {
        self.inputs.canonical.contains(module) && !self.declarations().unclaimed.contains(module)
    }

    fn placed(&self, name: &str) -> Option<&Placed<'i>> {
        self.placed
            .iter()
            .find(|placed| placed.member.name() == name)
    }

    fn fixtures(&self) -> Vec<&'i str> {
        self.placed
            .iter()
            .filter(|placed| matches!(placed.placement, Placement::Fixture { .. }))
            .map(|placed| placed.member.name())
            .collect()
    }

    /// The scopes `scope` is allowed directly: its own row and the owners of
    /// its modules' core edges.
    fn allowances(&self, scope: &Scope) -> BTreeSet<&'i Scope> {
        let declarations = self.declarations();
        let edge_owners = declarations
            .modules
            .iter()
            .filter(|(_, owner)| *owner == scope)
            .flat_map(|(module, _)| self.inputs.graph.targets(module))
            .filter_map(|target| declarations.modules.get(target));
        declarations
            .grants
            .get(scope)
            .into_iter()
            .flatten()
            .chain(edge_owners)
            .collect()
    }

    /// The crates a manifest of the crate-wide `scope` may declare: the
    /// allowances of the scope and of its children, each counted as its crate.
    fn crate_allowances(&self, scope: &Scope) -> BTreeSet<Scope> {
        std::iter::once(scope)
            .chain(self.declarations().children_of(scope))
            .flat_map(|nested| self.allowances(nested))
            .map(Scope::crate_scope)
            .filter(|allowed| allowed != scope)
            .collect()
    }

    /// The modules owned by `scope` or a scope nested in it.
    fn owned(&self, scope: &Scope) -> Vec<&'i str> {
        self.declarations()
            .modules
            .iter()
            .filter(|(_, owner)| scope.contains(owner))
            .map(|(module, _)| module.as_str())
            .collect()
    }

    /// A scope may be planned only while it owns modules and all are unclaimed.
    fn may_be_planned(&self, scope: &Scope) -> bool {
        let owned = self.owned(scope);
        !owned.is_empty() && owned.iter().all(|module| !self.is_claimed(module))
    }

    fn crate_member(&self, scope: &Scope) -> Option<&'i Member> {
        self.placed
            .iter()
            .find(|placed| placed.placement.is_artifact() && placed.scope.as_ref() == Some(scope))
            .map(|placed| placed.member)
    }

    fn layout(&self) -> Vec<Violation> {
        let catalog = &self.inputs.catalog.filters;
        self.placed
            .iter()
            .flat_map(
                |Placed {
                     member, placement, ..
                 }| {
                    let package = member.name().to_owned();
                    let misplaced = |expected: Option<String>| Violation::Misplaced {
                        package: package.clone(),
                        directory: member.directory().to_path_buf(),
                        expected,
                    };
                    let unknown = |class: &str| Violation::UnknownClass {
                        package: package.clone(),
                        class: class.to_owned(),
                    };
                    let mut found = Vec::new();
                    match placement {
                        Placement::Elsewhere => found.push(misplaced(None)),
                        Placement::Test { surface, class } => {
                            let expected = layout::test_package_name(surface, class);
                            if member.name() != expected {
                                found.push(misplaced(Some(expected)));
                            }
                            if !catalog.contains_key(*class) {
                                found.push(unknown(class));
                            }
                        }
                        Placement::Fixture { class } => {
                            let expected = layout::fixture_name(class);
                            if member.name() != expected {
                                found.push(misplaced(Some(expected)));
                            }
                            if *class == RESOURCE_FREE_CLASS || !catalog.contains_key(*class) {
                                found.push(unknown(class));
                            }
                        }
                        Placement::Crate | Placement::Tool => found.extend(
                            member
                                .target_kinds()
                                .filter(|kind| matches!(*kind, "test" | "bench" | "example"))
                                .map(|kind| Violation::OwnTestTarget {
                                    package: package.clone(),
                                    kind: kind.to_owned(),
                                }),
                        ),
                    }
                    found
                },
            )
            .collect()
    }

    fn ownership(&self) -> Vec<Violation> {
        let undeclared = self.placed.iter().filter_map(|placed| match &placed.scope {
            Some(scope)
                if placed.placement.is_artifact() && !self.declared_crates.contains(scope) =>
            {
                Some(Violation::UndeclaredScope {
                    package: placed.member.name().to_owned(),
                    scope: scope.clone(),
                })
            }
            _ => None,
        });
        let missing_crates = self
            .declared_crates
            .iter()
            .filter(|scope| {
                !self
                    .placed
                    .iter()
                    .any(|placed| placed.scope.as_ref() == Some(*scope))
            })
            .filter(|scope| !self.may_be_planned(scope))
            .map(|scope| Violation::MissingScope {
                scope: scope.clone(),
            });
        let missing_children = self
            .declarations()
            .children
            .keys()
            .filter(|child| {
                self.crate_member(&child.crate_scope())
                    .is_some_and(|member| {
                        let module = member.directory().join("src").join(child.path().join("/"));
                        !self
                            .inputs
                            .sources
                            .contains_key(&module.with_extension("rs"))
                            && !self.inputs.sources.contains_key(&module.join("mod.rs"))
                    })
            })
            .filter(|child| !self.may_be_planned(child))
            .map(|child| Violation::MissingScope {
                scope: child.clone(),
            });
        undeclared
            .chain(missing_crates)
            .chain(missing_children)
            .collect()
    }

    fn claimed_modules(&self) -> Vec<Violation> {
        let declarations = self.declarations();
        let owners: BTreeSet<&Scope> = declarations.modules.values().collect();
        let shared = owners.iter().filter_map(|scope| {
            let claimed: Vec<String> = declarations
                .modules_of(scope)
                .filter(|module| self.is_claimed(module))
                .map(str::to_owned)
                .collect();
            (claimed.len() > 1).then(|| Violation::SharedClaimedScope {
                scope: (*scope).clone(),
                modules: claimed,
            })
        });
        let outside_child = owners
            .iter()
            .filter(|scope| !scope.is_child() && declarations.children_of(scope).next().is_some())
            .flat_map(|scope| {
                declarations
                    .modules_of(scope)
                    .filter(|module| self.is_claimed(module))
                    .map(|module| Violation::ClaimedModuleOutsideChild {
                        module: module.to_owned(),
                        scope: (*scope).clone(),
                    })
            });
        shared.chain(outside_child).collect()
    }

    fn core_graph(&self) -> Vec<Violation> {
        let declarations = self.declarations();
        let graph = &self.inputs.graph;
        let unknown = declarations
            .modules
            .keys()
            .filter(|module| !graph.has(module))
            .map(|module| Violation::UnknownModule {
                module: module.clone(),
            });
        let unmapped = declarations.modules.keys().flat_map(|module| {
            graph
                .targets(module)
                .filter(|target| !declarations.modules.contains_key(*target))
                .map(|target| Violation::UnmappedEdgeTarget {
                    module: module.clone(),
                    target: target.to_owned(),
                })
        });
        unknown.chain(unmapped).collect()
    }

    /// Each member's first-party dependencies, fixture crates aside, against
    /// its scope's allowed crates.
    fn first_party(&self) -> Vec<Violation> {
        self.placed
            .iter()
            .filter_map(|placed| placed.scope.as_ref().map(|scope| (placed, scope)))
            .flat_map(|(placed, scope)| {
                let allowed = self.crate_allowances(scope);
                placed
                    .member
                    .dependencies()
                    .iter()
                    .filter_map(move |dependency| {
                        let target = self.placed(dependency.name())?;
                        if matches!(target.placement, Placement::Fixture { .. }) {
                            return None;
                        }
                        let permitted = target
                            .scope
                            .as_ref()
                            .is_some_and(|target| allowed.contains(target));
                        (!permitted).then(|| Violation::ForbiddenDependency {
                            package: placed.member.name().to_owned(),
                            dependency: dependency.name().to_owned(),
                            scope: scope.clone(),
                        })
                    })
            })
            .collect()
    }

    fn restricted(&self) -> Vec<Violation> {
        let restricted = &self.declarations().restricted;
        self.placed
            .iter()
            .flat_map(|placed| {
                placed
                    .member
                    .dependencies()
                    .iter()
                    .filter_map(move |dependency| {
                        let external = dependency.name().replace('-', "_");
                        let grantees = restricted.get(&external)?;
                        let granted = placed.scope.as_ref().is_some_and(|scope| {
                            grantees
                                .iter()
                                .any(|grantee| grantee.crate_scope() == *scope)
                        });
                        (!granted).then(|| Violation::RestrictedDependency {
                            package: placed.member.name().to_owned(),
                            external,
                        })
                    })
            })
            .collect()
    }

    fn artifacts(&self) -> Vec<Violation> {
        let declared = &self.declarations().artifacts;
        let crates: Vec<&Placed<'i>> = self
            .placed
            .iter()
            .filter(|placed| placed.placement.is_artifact())
            .collect();
        let compared = crates.iter().map(|placed| {
            let package = placed.member.name();
            let Some(row) = declared.get(package) else {
                return Some(Violation::UndeclaredArtifact {
                    package: package.to_owned(),
                });
            };
            let manifest: BTreeSet<String> = placed
                .member
                .dependencies()
                .iter()
                .filter(|dependency| !dependency.is_development())
                .filter(|dependency| self.placed(dependency.name()).is_some())
                .map(|dependency| dependency.name().to_owned())
                .collect();
            (manifest != *row).then(|| Violation::ArtifactDependencies {
                artifact: package.to_owned(),
                declared: row.clone(),
                manifest,
            })
        });
        let unknown = declared
            .keys()
            .filter(|artifact| {
                !crates
                    .iter()
                    .any(|placed| placed.member.name() == *artifact)
            })
            .map(|artifact| {
                Some(Violation::UnknownArtifact {
                    artifact: artifact.clone(),
                })
            });
        compared.chain(unknown).flatten().collect()
    }

    fn classes(&self) -> Vec<Violation> {
        let fixtures = self.fixtures();
        let dependencies = self.placed.iter().filter_map(|placed| {
            let Placement::Test { class, .. } = placed.placement else {
                return None;
            };
            let expected: BTreeSet<String> = (class != RESOURCE_FREE_CLASS)
                .then(|| layout::fixture_name(class))
                .into_iter()
                .collect();
            let actual: BTreeSet<String> = placed
                .member
                .dependencies()
                .iter()
                .map(Dependency::name)
                .filter(|name| fixtures.contains(name))
                .map(str::to_owned)
                .collect();
            (actual != expected).then(|| Violation::FixtureDependencies {
                package: placed.member.name().to_owned(),
                expected,
                actual,
            })
        });
        let filters = &self.inputs.catalog.filters;
        let missing =
            (!filters.contains_key(RESOURCE_FREE_CLASS)).then(|| Violation::MissingProfile {
                class: RESOURCE_FREE_CLASS.to_owned(),
            });
        let profiles = filters.iter().filter_map(|(class, actual)| {
            let expected = if class == RESOURCE_FREE_CLASS {
                resource_free_filter(&fixtures)
            } else {
                let fixture = layout::fixture_name(class);
                if !fixtures.contains(&fixture.as_str()) {
                    return Some(Violation::ProfileWithoutFixture {
                        class: class.clone(),
                    });
                }
                format!("rdeps({fixture})")
            };
            (actual.as_deref() != Some(expected.as_str())).then(|| Violation::ProfileFilter {
                class: class.clone(),
                expected,
                actual: actual.clone(),
            })
        });
        dependencies.chain(missing).chain(profiles).collect()
    }

    /// `ordinary`: every `crate::` path in a child scope's files reaching
    /// another scope of its crate is covered by one of the child's allowances.
    fn ordinary(&self) -> Vec<Violation> {
        self.declarations()
            .children
            .keys()
            .filter_map(|child| Some((child, self.crate_member(&child.crate_scope())?)))
            .flat_map(|(child, member)| self.ungranted_paths(child, member))
            .collect()
    }

    fn ungranted_paths(&self, child: &Scope, member: &Member) -> Vec<Violation> {
        let declarations = self.declarations();
        let krate = child.crate_scope();
        let source_root = member.directory().join("src");
        let allowances = self.allowances(child);
        let covers = |target: &Scope| {
            child.contains(target)
                || allowances.iter().any(|allowed| {
                    *allowed == target || (allowed.is_child() && allowed.contains(target))
                })
        };
        self.inputs
            .sources
            .iter()
            .filter(|(file, _)| {
                file.strip_prefix(&source_root).is_ok_and(|relative| {
                    declarations.resolve(&krate, &module_path(relative)) == *child
                })
            })
            .flat_map(|(file, text)| {
                paths::crate_paths(text)
                    .into_iter()
                    .map(move |path| (file, path))
            })
            .filter_map(|(file, path)| {
                let target = declarations.resolve(&krate, &path.segments);
                (!covers(&target)).then(|| Violation::UngrantedPath {
                    file: file.clone(),
                    line: path.line,
                    path: path.segments.join("::"),
                    scope: child.clone(),
                    target,
                })
            })
            .collect()
    }
}

/// Everything `inputs` violates, in a stable order.
pub(crate) fn check(inputs: &Inputs) -> Vec<Violation> {
    let check = Check::new(inputs);
    [
        check.layout(),
        check.ownership(),
        check.claimed_modules(),
        check.core_graph(),
        check.first_party(),
        check.restricted(),
        check.artifacts(),
        check.classes(),
        check.ordinary(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Checks the workspace enclosing the current directory.
///
/// # Errors
///
/// When the workspace, the binding page, core's module graph or the nextest
/// configuration cannot be read as the declaration it must be.
pub fn run() -> Result<ExitCode, Box<dyn Error>> {
    let violations = check(&Inputs::load()?);
    Ok(crate::verdict(
        "The workspace matches the binding's §7 and §8 and core's module graph.",
        "The workspace and its topology declarations disagree:",
        &violations,
    ))
}

#[cfg(test)]
mod tests;
