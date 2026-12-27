//! `render-guide` and `check-guide`: every Rust example the usage guide shows
//! is the code of a test.
//!
//! A test source of the API surface marks an example, and a page names it
//! between two markers of its own. Rendering puts the one in the other, and
//! checking renders without writing. An example is whole statements of a test
//! the runner lists, and is refused where an attribute or an earlier `return`
//! could keep them from running. A function an example declares runs where the
//! test calls it, and the lint that refuses an uncalled one stays on. What a
//! macro or a call that ends the process does is left to review.

mod pages;
mod regions;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::layout::{Placement, placement};
use crate::topology::{files, rust_sources};
use crate::workspace::Workspace;

use pages::{Fault, expand};
use regions::{Refusal, Region, regions};

/// The guide's directory, relative to the workspace root.
const GUIDE: &str = "docs/guide";
/// The surface whose tests the guide shows.
const SURFACE: &str = "api";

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

/// Every example `sources` mark, each once and where a test run lists it.
fn examples(
    sources: &BTreeMap<PathBuf, String>,
    listed: &BTreeSet<PathBuf>,
) -> Result<Vec<Region>, Vec<Finding>> {
    let mut findings = Vec::new();
    let mut marked: Vec<(&PathBuf, Region)> = Vec::new();
    for (file, text) in sources {
        match regions(text) {
            Ok(regions) => marked.extend(regions.into_iter().map(|region| (file, region))),
            Err(refusals) => findings.extend(refusals.into_iter().map(|refusal| Finding::Source {
                file: file.clone(),
                refusal,
            })),
        }
    }
    let mut first_marked: BTreeMap<&str, (&PathBuf, usize)> = BTreeMap::new();
    for (file, region) in &marked {
        if !listed.contains(*file) {
            findings.push(Finding::Unscheduled {
                file: (*file).clone(),
                line: region.line,
            });
        }
        if let Some((first, line)) = first_marked.get(region.id.as_str()) {
            findings.push(Finding::Duplicate {
                id: region.id.clone(),
                first: ((*first).clone(), *line),
                second: ((*file).clone(), region.line),
            });
        } else {
            first_marked.insert(&region.id, (file, region.line));
        }
    }
    if findings.is_empty() {
        Ok(marked.into_iter().map(|(_, region)| region).collect())
    } else {
        Err(findings)
    }
}

/// The pages whose text rendering changes, with the text it gives them.
type Stale = Result<BTreeMap<PathBuf, String>, Vec<Finding>>;

fn stale(
    pages: &BTreeMap<PathBuf, String>,
    sources: &BTreeMap<PathBuf, String>,
    listed: &BTreeSet<PathBuf>,
) -> Stale {
    let examples = examples(sources, listed)?;
    let examples = examples
        .iter()
        .map(|region| (region.id.as_str(), region.code.as_str()))
        .collect();
    let mut findings = Vec::new();
    let mut stale = BTreeMap::new();
    let mut shown = 0;
    for (page, text) in pages {
        match expand(text, &examples) {
            Ok((expanded, blocks)) => {
                shown += blocks;
                if expanded != *text {
                    stale.insert(page.clone(), expanded);
                }
            }
            Err(faults) => findings.extend(faults.into_iter().map(|fault| Finding::Page {
                page: page.clone(),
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

fn render_workspace(workspace: &Workspace) -> Result<Stale, Box<dyn Error>> {
    let root = workspace.root();
    let pages = files(root, Path::new(GUIDE), "md")
        .map_err(|error| format!("cannot read {GUIDE}: {error}"))?
        .into_iter()
        .collect();
    let sources = rust_sources(root, &workspace.test_root().join(SURFACE))?
        .into_iter()
        .collect();
    let listed = listed_roots(workspace, |directory| {
        let manifest = directory.join("Cargo.toml");
        fs::read_to_string(root.join(&manifest))
            .map_err(|error| format!("cannot read {}: {error}", manifest.display()).into())
    })?;
    Ok(stale(&pages, &sources, &listed))
}

/// Compares the guide of the workspace enclosing the current directory with the
/// tests it shows, writing nothing.
///
/// # Errors
///
/// When the workspace, a page or a source cannot be read.
pub fn check() -> Result<ExitCode, Box<dyn Error>> {
    let findings = match render_workspace(&Workspace::load()?)? {
        Ok(stale) => stale
            .into_keys()
            .map(|page| Finding::Drift { page })
            .collect(),
        Err(findings) => findings,
    };
    Ok(crate::verdict(
        "Every Rust example the guide shows is the code of a test.",
        "The guide does not show what the tests run:",
        &findings,
    ))
}

/// Rewrites the pages of that guide whose examples differ from their tests, or
/// none where anything is refused.
///
/// # Errors
///
/// As [`check`], and when a page cannot be written.
pub fn render() -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    match render_workspace(&workspace)? {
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
