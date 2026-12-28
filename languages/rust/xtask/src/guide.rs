//! `render-guide` and `check-guide`: every Rust example the usage guide shows
//! is the code of a test.
//!
//! A test source of the API surface marks an example, and a page names it
//! between two markers of its own. Rendering puts the one in the other, and
//! checking renders without writing. The check shows that an example is whole
//! statements of a test the runner lists, and refuses an attribute it does not
//! know and an earlier `return`. It does not show what the statements do. A
//! test that marks a function has to call it and assert its effect, because the
//! lint against unused declarations asks only that something name the function.
//! What a macro or a call that ends the process does is left to review.
//!
//! The check also follows each link of a page to a file of the repository, and
//! holds the manifests the pages show to one release of the Parallax crates, that
//! of the workspace's version.

pub(crate) mod links;
pub(crate) mod markdown;
mod pages;
pub(crate) mod regions;
mod releases;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::layout::{Placement, placement};
use crate::release::{tag, version};
use crate::topology::{files, rust_sources};
use crate::workspace::Workspace;

use links::{REPOSITORY, Target, broken};
use markdown::Contents;
use pages::{Fault, expand};
use regions::{Refusal, Region, regions};
use releases::{Release, mismatched};

/// The guide's directory, relative to the workspace root.
const GUIDE: &str = "docs/guide";
/// The surface whose tests the guide shows.
const SURFACE: &str = "api";

/// Each page of the guide by its path relative to the workspace root.
type Pages = BTreeMap<PathBuf, String>;
/// What each page holds, by the same path.
type Read<'p> = BTreeMap<&'p Path, Contents<'p>>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finding {
    Source {
        file: PathBuf,
        refusal: Refusal,
    },
    /// The file marking the example is no root of a test target that runs.
    Unscheduled {
        file: PathBuf,
        line: usize,
    },
    Duplicate {
        id: String,
        first: (PathBuf, usize),
        second: (PathBuf, usize),
    },
    Page {
        page: PathBuf,
        fault: Fault,
    },
    ShowsNothing,
    /// No manifest of a page depends on a Parallax crate.
    InstallsNothing,
    /// The guide's manifests name another release than that of the workspace's
    /// version.
    OtherVersion {
        named: Release,
        tag: String,
    },
    Drift {
        page: PathBuf,
    },
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source { file, refusal } => write!(formatter, "{}:{refusal}", file.display()),
            Self::Unscheduled { file, line } => write!(
                formatter,
                "{}:{line}: the file is no root of a `[[test]]` target whose tests the runner lists",
                file.display()
            ),
            Self::Duplicate {
                id,
                first: (first, first_line),
                second: (second, second_line),
            } => write!(
                formatter,
                "{}:{second_line}: {}:{first_line} marks an example `{id}` too",
                second.display(),
                first.display()
            ),
            Self::Page { page, fault } => write!(formatter, "{}:{fault}", page.display()),
            Self::ShowsNothing => write!(formatter, "no page under {GUIDE} shows an example"),
            Self::InstallsNothing => write!(
                formatter,
                "no page under {GUIDE} shows a dependency on a Parallax crate"
            ),
            Self::OtherVersion { named, tag } => write!(
                formatter,
                "the guide takes the Parallax crates from {named}, and the workspace's version is released as `{tag}`"
            ),
            Self::Drift { page } => write!(
                formatter,
                "{} differs from the tests it shows; run `cargo xtask render-guide`",
                page.display()
            ),
        }
    }
}

/// The names of the test targets `manifest` runs without the test harness,
/// which list no `#[test]` function.
fn without_harness(manifest: &str) -> Result<BTreeSet<String>, toml::de::Error> {
    let document: toml::Table = manifest.parse()?;
    Ok(document
        .get("test")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|target| target.get("harness").and_then(toml::Value::as_bool) == Some(false))
        .filter_map(|target| target.get("name")?.as_str().map(str::to_owned))
        .collect())
}

/// The root source of each test target of the surface whose `#[test]`
/// functions the runner lists. `manifest` answers a member's manifest, given
/// its directory.
fn listed_roots(
    workspace: &Workspace,
    manifest: impl Fn(&Path) -> Result<String, Box<dyn Error>>,
) -> Result<BTreeSet<PathBuf>, Box<dyn Error>> {
    workspace
        .members()
        .iter()
        .filter(|member| {
            matches!(
                placement(member, workspace.test_root()),
                Placement::Test { surface, .. } if surface == SURFACE
            )
        })
        .map(|member| {
            let without_harness = without_harness(&manifest(member.directory())?)?;
            Ok(member
                .targets()
                .iter()
                .filter(|target| target.is_test() && !without_harness.contains(target.name()))
                .map(|target| target.root().to_path_buf())
                .collect::<Vec<_>>())
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|roots| roots.into_iter().flatten().collect())
}

/// Every example `sources` mark, by its id, with the file that marks it: each
/// once and where a test run lists it.
fn examples<'s>(
    sources: &'s BTreeMap<PathBuf, String>,
    listed: &BTreeSet<PathBuf>,
) -> Result<BTreeMap<String, (&'s PathBuf, Region)>, Vec<Finding>> {
    let mut findings = Vec::new();
    let mut examples: BTreeMap<String, (&PathBuf, Region)> = BTreeMap::new();
    for (file, text) in sources {
        let regions = regions(text).unwrap_or_else(|refusals| {
            findings.extend(refusals.into_iter().map(|refusal| Finding::Source {
                file: file.clone(),
                refusal,
            }));
            Vec::new()
        });
        for region in regions {
            if !listed.contains(file) {
                findings.push(Finding::Unscheduled {
                    file: file.clone(),
                    line: region.line,
                });
            }
            match examples.entry(region.id.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert((file, region));
                }
                Entry::Occupied(entry) => {
                    let (first, marked) = entry.get();
                    findings.push(Finding::Duplicate {
                        id: region.id,
                        first: ((*first).clone(), marked.line),
                        second: (file.clone(), region.line),
                    });
                }
            }
        }
    }
    if findings.is_empty() {
        Ok(examples)
    } else {
        Err(findings)
    }
}

/// The pages whose text rendering changes, with the text it gives them.
type Stale = Result<Pages, Vec<Finding>>;

fn read(pages: &Pages) -> Read<'_> {
    pages
        .iter()
        .map(|(page, text)| (page.as_path(), Contents::of(text)))
        .collect()
}

fn stale(
    pages: &Read<'_>,
    sources: &BTreeMap<PathBuf, String>,
    listed: &BTreeSet<PathBuf>,
) -> Stale {
    let examples = examples(sources, listed)?;
    let code_of = |id: &str| examples.get(id).map(|(_, region)| region.code.as_str());
    let mut findings = Vec::new();
    let mut stale = BTreeMap::new();
    let mut shown = 0;
    for (&page, contents) in pages {
        match expand(contents, code_of) {
            Ok((expanded, blocks)) => {
                shown += blocks;
                if expanded != contents.page {
                    stale.insert(page.to_path_buf(), expanded);
                }
            }
            Err(faults) => findings.extend(faults.into_iter().map(|fault| Finding::Page {
                page: page.to_path_buf(),
                fault,
            })),
        }
    }
    if findings.is_empty() && shown == 0 {
        findings.push(Finding::ShowsNothing);
    }
    if findings.is_empty() {
        Ok(stale)
    } else {
        Err(findings)
    }
}

/// What is wrong with the links and the manifests of `pages`. `target` answers
/// what stands at a path from the repository's root, and `tag` releases the
/// workspace's version.
fn unsound(
    pages: &Read<'_>,
    tag: &str,
    target: impl Fn(&Path) -> Result<Target, Box<dyn Error>>,
) -> Result<Vec<Finding>, Box<dyn Error>> {
    let mut findings: Vec<Finding> = broken(pages, target)?
        .into_iter()
        .map(|(page, fault)| Finding::Page {
            page: page.to_path_buf(),
            fault,
        })
        .collect();
    let mut first = None;
    for (page, contents) in pages {
        let faults = mismatched(contents, &mut first);
        findings.extend(faults.into_iter().map(|fault| Finding::Page {
            page: page.to_path_buf(),
            fault,
        }));
    }
    if findings.is_empty() {
        findings.extend(match first {
            None => Some(Finding::InstallsNothing),
            Some(named) if named.tag != tag => Some(Finding::OtherVersion {
                named,
                tag: tag.to_owned(),
            }),
            Some(_) => None,
        });
    }
    Ok(findings)
}

/// What stands at `path`.
fn target_at(path: &Path) -> Result<Target, Box<dyn Error>> {
    let read = if path.is_dir() || path.extension().is_none_or(|extension| extension != "md") {
        fs::metadata(path).map(|_| Target::Other)
    } else {
        fs::read_to_string(path).map(Target::Markdown)
    };
    match read {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(Target::Missing)
        }
        read => read.map_err(|error| format!("cannot read {}: {error}", path.display()).into()),
    }
}

fn guide_of(workspace: &Workspace) -> Result<Pages, Box<dyn Error>> {
    Ok(files(workspace.root(), Path::new(GUIDE), "md")
        .map_err(|error| format!("cannot read {GUIDE}: {error}"))?
        .into_iter()
        .collect())
}

fn render_workspace(workspace: &Workspace, pages: &Read<'_>) -> Result<Stale, Box<dyn Error>> {
    let root = workspace.root();
    let sources = rust_sources(root, &workspace.test_root().join(SURFACE))?
        .into_iter()
        .collect();
    let listed = listed_roots(workspace, |directory| {
        let manifest = directory.join("Cargo.toml");
        fs::read_to_string(root.join(&manifest))
            .map_err(|error| format!("cannot read {}: {error}", manifest.display()).into())
    })?;
    Ok(stale(pages, &sources, &listed))
}

/// Compares the guide of the workspace enclosing the current directory with the
/// tests it shows, and its links and manifests with what they name, writing
/// nothing.
///
/// # Errors
///
/// When the workspace, a page, a source or the target of a link cannot be read.
pub fn check() -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    let pages = guide_of(&workspace)?;
    let pages = read(&pages);
    let mut findings = match render_workspace(&workspace, &pages)? {
        Ok(stale) => stale
            .into_keys()
            .map(|page| Finding::Drift { page })
            .collect(),
        Err(findings) => findings,
    };
    let tag = tag(&version(&workspace)?);
    findings.extend(unsound(&pages, &tag, |path| {
        target_at(&workspace.root().join(REPOSITORY).join(path))
    })?);
    Ok(crate::verdict(
        "Every Rust example the guide shows is the code of a test, its links lead to files and headings of the repository, and its manifests name the workspace's release.",
        "The guide does not show what the tests run:",
        &findings,
    ))
}

/// Rewrites the pages of that guide whose examples differ from their tests, or
/// none where anything is refused.
///
/// # Errors
///
/// When the workspace, a page or a source cannot be read, or a page cannot be
/// written.
pub fn render() -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    match render_workspace(&workspace, &read(&guide_of(&workspace)?))? {
        Ok(stale) => {
            for (page, text) in &stale {
                fs::write(workspace.root().join(page), text)?;
                println!("wrote {}", page.display());
            }
            println!("Every Rust example the guide shows is the code of a test.");
            Ok(ExitCode::SUCCESS)
        }
        Err(findings) => Ok(crate::verdict(
            "",
            "The guide cannot be rendered:",
            &findings,
        )),
    }
}

#[cfg(test)]
mod tests;
