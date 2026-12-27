//! `check-topology`: the workspace Cargo describes against the binding page's
//! §7 and §8 declarations and core's module graph.
//!
//! It reads the binding page, core's module graph and slice claims, the
//! nextest catalog, Cargo's metadata and the crates' Rust sources itself and
//! shares no code with the reference harness, so the declarations and the
//! manifests stay independently checked.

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
    /// Each Rust source of the crates and the tool, keyed by its path
    /// relative to the workspace root.
    sources: BTreeMap<PathBuf, String>,
}

fn read(root: &Path, relative: &str) -> Result<String, Box<dyn Error>> {
    fs::read_to_string(root.join(relative))
        .map_err(|error| format!("cannot read {relative}: {error}").into())
}

/// Every Rust source under `directory`, keyed by its path relative to
/// `root`.
pub(crate) fn rust_sources(root: &Path, directory: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    files(root, directory, "rs")
}

/// Every file under `directory` whose extension is `wanted`, keyed by its path
/// relative to `root`.
pub(crate) fn files(
    root: &Path,
    directory: &Path,
    wanted: &str,
) -> io::Result<Vec<(PathBuf, String)>> {
    fs::read_dir(root.join(directory))?
        .map(|entry| {
            let entry = entry?;
            let relative = directory.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                files(root, &relative, wanted)
            } else if relative
                .extension()
                .is_some_and(|extension| extension == wanted)
            {
                Ok(vec![(relative, fs::read_to_string(entry.path())?)])
            } else {
                Ok(Vec::new())
            }
        })
        .collect::<io::Result<Vec<_>>>()
        .map(|nested| nested.into_iter().flatten().collect())
}

/// Every Rust source under the `src/` of each crate and the tool, keyed by
/// its path relative to `root`.
fn artifact_sources(root: &Path, workspace: &Workspace) -> io::Result<BTreeMap<PathBuf, String>> {
    workspace
        .members()
        .iter()
        .filter(|member| layout::placement(member, workspace.test_root()).is_artifact())
        .map(|member| rust_sources(root, &member.directory().join("src")))
        .collect::<io::Result<Vec<_>>>()
        .map(|sources| sources.into_iter().flatten().collect())
}

impl Inputs {
    /// The inputs of the workspace enclosing the current directory.
    pub(crate) fn load() -> Result<Self, Box<dyn Error>> {
        let workspace = Workspace::load()?;
        let root = workspace.root().to_path_buf();
        let sources = artifact_sources(&root, &workspace)?;
        Ok(Self::new(
            workspace,
            &read(&root, BINDING_PAGE)?,
            &read(&root, CORE_GRAPH)?,
            &read(&root, SLICES)?,
            &read(&root, NEXTEST_CONFIGURATION)?,
            sources,
        )?)
    }

    /// The inputs made of `workspace`, the binding page `page`, core's module
    /// graph document `graph` and slice claims `slices`, the nextest
    /// configuration `nextest` and the Rust `sources` of the crates and the
    /// tool, keyed by their paths relative to the workspace root.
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

/// The scope a crate or the tool is, named as Rust source imports it.
fn crate_scope_of(member: &Member) -> Scope {
    Scope::of_crate(
        &member
            .library()
            .map_or_else(|| member.name().replace('-', "_"), str::to_owned),
    )
}

/// The scope a surface's test packages share.
fn surface_scope(surface: &str) -> Scope {
    Scope::of_crate(&format!("parallax_test_{surface}"))
}

/// The filter selecting the tests of `class`: its test packages and its
/// fixture crate, by name. A package's name is held to its directory and its
/// fixture dependency, and selecting by name keeps a package that reaches a
/// fixture crate only through another crate out of the class.
fn class_filter(class: &str) -> String {
    format!("package(/^parallax-(fixture|test-.+)-{class}$/)")
}

/// The filter the resource-free class derives from the classes the fixture
/// crates provide: every test in none of them.
fn resource_free_filter(classes: &[&str]) -> String {
    let selected: Vec<String> = classes.iter().map(|class| class_filter(class)).collect();
    match selected.as_slice() {
        [] => "all()".to_owned(),
        [one] => format!("not {one}"),
        many => format!("not ({})", many.join(" | ")),
    }
}

/// The module path a source file at `relative`, under its crate's `src/`,
/// holds by Rust's default module layout.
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

/// One source file of a crate or the tool: the module it holds and the most
/// specific declared scope owning that module.
struct Source<'i> {
    file: &'i Path,
    text: &'i str,
    module: Vec<String>,
    owner: Scope,
}

/// What a dependency names: a member of the workspace, a path outside every
/// member, or an external package.
enum Target<'c, 'i> {
    Member(&'c Placed<'i>),
    UnknownPath,
    External,
}

/// The comparison over one set of inputs.
struct Check<'i> {
    inputs: &'i Inputs,
    placed: Vec<Placed<'i>>,
    declared_crates: BTreeSet<Scope>,
    sources: Vec<Source<'i>>,
}

impl<'i> Check<'i> {
    fn new(inputs: &'i Inputs) -> Self {
        let declarations = &inputs.declarations;
        let declared_crates: BTreeSet<Scope> = declarations
            .scopes()
            .into_iter()
            .map(Scope::crate_scope)
            .collect();
        let placed: Vec<Placed<'i>> = inputs
            .workspace
            .members()
            .iter()
            .map(|member| {
                let placement = layout::placement(member, inputs.workspace.test_root());
                let scope = match placement {
                    Placement::Crate | Placement::Tool | Placement::Fixture { .. } => {
                        Some(crate_scope_of(member))
                    }
                    Placement::Test { surface, .. } => Some(surface_scope(surface)),
                    Placement::Elsewhere => None,
                };
                Placed {
                    member,
                    placement,
                    scope,
                }
            })
            .collect();
        let sources = inputs
            .sources
            .iter()
            .filter_map(|(file, text)| {
                let (krate, relative) = placed.iter().find_map(|placed| {
                    let relative = file
                        .strip_prefix(placed.member.directory().join("src"))
                        .ok()?;
                    placed
                        .placement
                        .is_artifact()
                        .then_some((placed.scope.as_ref()?, relative))
                })?;
                let module = module_path(relative);
                Some(Source {
                    file,
                    text,
                    owner: declarations.resolve(krate, &module),
                    module,
                })
            })
            .collect();
        Self {
            inputs,
            placed,
            declared_crates,
            sources,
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

    /// The member a path dependency's directory holds; Cargo names a
    /// first-party crate by its path, never by its name alone.
    fn target(&self, dependency: &Dependency) -> Target<'_, 'i> {
        match dependency.path() {
            None => Target::External,
            Some(path) => self
                .placed
                .iter()
                .find(|placed| placed.member.directory() == path)
                .map_or(Target::UnknownPath, Target::Member),
        }
    }

    /// Each first-party dependency of `placed` with the member it names.
    fn first_party<'c>(
        &'c self,
        placed: &'c Placed<'i>,
    ) -> impl Iterator<Item = (&'c Dependency, &'c Placed<'i>)> {
        placed
            .member
            .dependencies()
            .iter()
            .filter_map(move |dependency| match self.target(dependency) {
                Target::Member(target) => Some((dependency, target)),
                Target::UnknownPath | Target::External => None,
            })
    }

    /// The classes the fixture crates provide.
    fn resource_classes(&self) -> Vec<&'i str> {
        let classes: BTreeSet<&'i str> = self
            .placed
            .iter()
            .filter_map(|placed| match placed.placement {
                Placement::Fixture { class } => Some(class),
                _ => None,
            })
            .collect();
        classes.into_iter().collect()
    }

    /// The scopes `scope` is allowed directly: its own row and the owners of
    /// its modules' core edges.
    fn allowances(&self, scope: &Scope) -> BTreeSet<&'i Scope> {
        let declarations = self.declarations();
        let edge_owners = declarations
            .modules_of(scope)
            .flat_map(|module| self.inputs.graph.targets(module))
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

    /// A scope may be planned only while it owns modules and all are unclaimed.
    fn may_be_planned(&self, scope: &Scope) -> bool {
        let mut owned = self.declarations().modules_of(scope).peekable();
        owned.peek().is_some() && owned.all(|module| !self.is_claimed(module))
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
            Some(scope) if !self.declared_crates.contains(scope) => {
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
        let (in_surfaces, in_crates): (Vec<&Scope>, Vec<&Scope>) =
            self.declarations().children.keys().partition(|child| {
                layout::SURFACES
                    .iter()
                    .any(|surface| surface_scope(surface) == child.crate_scope())
            });
        let surface_children = in_surfaces
            .into_iter()
            .map(|child| Violation::ChildOfTestSurface {
                scope: child.clone(),
            });
        let missing_children = in_crates
            .into_iter()
            .filter(|child| {
                !self.sources.iter().any(|source| {
                    source.owner.crate_scope() == child.crate_scope()
                        && source.module == child.path()
                })
            })
            .filter(|child| !self.may_be_planned(child))
            .map(|child| Violation::MissingScope {
                scope: child.clone(),
            });
        undeclared
            .chain(missing_crates)
            .chain(surface_children)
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
        let unmapped_claim = self
            .inputs
            .canonical
            .iter()
            .filter(|module| !declarations.modules.contains_key(*module))
            .map(|module| Violation::UnmappedModule {
                module: module.clone(),
            });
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
        unmapped_claim.chain(unknown).chain(unmapped).collect()
    }

    /// Each scoped member's dependencies on crates, the tool and fixture
    /// crates, against its scope's allowed crates.
    fn allowance(&self) -> Vec<Violation> {
        self.placed
            .iter()
            .filter_map(|placed| placed.scope.as_ref().map(|scope| (placed, scope)))
            .flat_map(|(placed, scope)| {
                let allowed = self.crate_allowances(scope);
                self.first_party(placed)
                    .filter(|(_, target)| !matches!(target.placement, Placement::Test { .. }))
                    .filter(move |(_, target)| {
                        !target
                            .scope
                            .as_ref()
                            .is_some_and(|target| allowed.contains(target))
                    })
                    .map(|(dependency, _)| Violation::ForbiddenDependency {
                        package: placed.member.name().to_owned(),
                        dependency: dependency.name().to_owned(),
                        scope: scope.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// No member depends on a test package, and no path dependency leaves the
    /// workspace's members.
    fn test_root(&self) -> Vec<Violation> {
        self.placed
            .iter()
            .flat_map(|placed| {
                let package = placed.member.name();
                placed
                    .member
                    .dependencies()
                    .iter()
                    .filter_map(move |dependency| {
                        let dependency_name = dependency.name().to_owned();
                        match self.target(dependency) {
                            Target::UnknownPath => Some(Violation::UnknownPathDependency {
                                package: package.to_owned(),
                                dependency: dependency_name,
                            }),
                            Target::Member(target)
                                if matches!(target.placement, Placement::Test { .. }) =>
                            {
                                Some(Violation::TestRootDependency {
                                    package: package.to_owned(),
                                    dependency: dependency_name,
                                })
                            }
                            Target::Member(_) | Target::External => None,
                        }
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
                    .filter(|dependency| matches!(self.target(dependency), Target::External))
                    .filter_map(move |dependency| {
                        let external = dependency.name().replace('-', "_");
                        let grantees = restricted.get(&external)?;
                        let granted = placed
                            .scope
                            .as_ref()
                            .is_some_and(|scope| grantees.contains(scope));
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
        let compared = crates.iter().flat_map(|placed| {
            let package = placed.member.name();
            let Some(row) = declared.get(package) else {
                return vec![Violation::UndeclaredArtifact {
                    package: package.to_owned(),
                }];
            };
            let dependencies = placed.member.dependencies();
            let first_party: BTreeSet<String> = dependencies
                .iter()
                .filter(|dependency| !dependency.is_development())
                .filter(|dependency| {
                    matches!(self.target(dependency), Target::Member(target) if target.placement.is_artifact())
                })
                .map(|dependency| dependency.name().to_owned())
                .collect();
            let external: BTreeSet<String> = dependencies
                .iter()
                .filter(|dependency| dependency.is_runtime())
                .filter(|dependency| matches!(self.target(dependency), Target::External))
                .map(|dependency| dependency.name().to_owned())
                .collect();
            let artifacts =
                (first_party != row.artifacts).then(|| Violation::ArtifactDependencies {
                    artifact: package.to_owned(),
                    declared: row.artifacts.clone(),
                    manifest: first_party,
                });
            let externals = (external != row.externals).then(|| Violation::ExternalDependencies {
                artifact: package.to_owned(),
                declared: row.externals.clone(),
                manifest: external,
            });
            artifacts.into_iter().chain(externals).collect()
        });
        let unknown = declared
            .keys()
            .filter(|artifact| {
                !crates
                    .iter()
                    .any(|placed| placed.member.name() == *artifact)
            })
            .map(|artifact| Violation::UnknownArtifact {
                artifact: artifact.clone(),
            });
        compared.chain(unknown).collect()
    }

    fn classes(&self) -> Vec<Violation> {
        let classes = self.resource_classes();
        let dependencies = self.placed.iter().filter_map(|placed| {
            let Placement::Test { class, .. } = placed.placement else {
                return None;
            };
            let expected: BTreeSet<String> = (class != RESOURCE_FREE_CLASS)
                .then(|| layout::fixture_name(class))
                .into_iter()
                .collect();
            let actual: BTreeSet<String> = self
                .first_party(placed)
                .filter(|(_, target)| matches!(target.placement, Placement::Fixture { .. }))
                .map(|(_, target)| target.member.name().to_owned())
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
                resource_free_filter(&classes)
            } else if classes.contains(&class.as_str()) {
                class_filter(class)
            } else {
                return Some(Violation::ProfileWithoutFixture {
                    class: class.clone(),
                });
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
    /// another scope of its crate names one of the child's allowances.
    fn ordinary(&self) -> Vec<Violation> {
        let declarations = self.declarations();
        self.sources
            .iter()
            .filter(|source| source.owner.is_child())
            .flat_map(|source| {
                let allowances = self.allowances(&source.owner);
                let krate = source.owner.crate_scope();
                match paths::crate_paths(source.text) {
                    Err(error) => vec![Violation::UnlexableSource {
                        file: source.file.to_path_buf(),
                        reason: error.to_string(),
                    }],
                    Ok(found) => found
                        .into_iter()
                        .filter_map(|path| {
                            let target = declarations.resolve(&krate, &path.segments);
                            (target != source.owner && !allowances.contains(&&target)).then(|| {
                                Violation::UngrantedPath {
                                    file: source.file.to_path_buf(),
                                    line: path.line,
                                    path: path.segments.join("::"),
                                    scope: source.owner.clone(),
                                    target,
                                }
                            })
                        })
                        .collect(),
                }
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
        check.allowance(),
        check.test_root(),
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
/// When the workspace, a source, the binding page, core's module graph or
/// slice claims, or the nextest configuration cannot be read as what it must
/// be.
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
