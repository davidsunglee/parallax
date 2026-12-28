//! `check-release` and `build-release`: what has to hold before a commit is
//! released, and what an application gets from the tag afterwards.

use std::error::Error;
use std::fs;
use std::process::{Command, ExitCode};

use pulldown_cmark::HeadingLevel;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::application::{Application, Locked};
use crate::guide::links::is_external;
use crate::guide::markdown::Contents;
use crate::workspace::Workspace;

const NOTES: &str = "docs/releases.md";

#[derive(Deserialize)]
struct Manifest {
    workspace: Table,
}

#[derive(Deserialize)]
struct Table {
    package: Package,
}

#[derive(Deserialize)]
struct Package {
    version: String,
}

/// GitHub's answer to which runs a workflow had.
#[derive(Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    event: String,
    head_branch: String,
    head_sha: String,
    status: String,
    /// `null` until the run completes.
    conclusion: Option<String>,
}

#[derive(Deserialize)]
struct Reference {
    #[serde(rename = "ref")]
    name: String,
}

/// The version the workspace's crates share.
pub(crate) fn version(workspace: &Workspace) -> Result<String, Box<dyn Error>> {
    let manifest = fs::read_to_string(workspace.root().join("Cargo.toml"))?;
    let manifest: Manifest = toml::from_str(&manifest)?;
    Ok(manifest.workspace.package.version)
}

/// The tag that releases `version`.
pub(crate) fn tag(version: &str) -> String {
    format!("rust-v{version}")
}

/// What `notes` say under the one heading that names `version`.
fn section<'n>(notes: &'n str, version: &str) -> Result<&'n str, String> {
    let contents = Contents::of(notes);
    let headings: Vec<_> = contents
        .headings
        .iter()
        .filter(|heading| !heading.nested && heading.level <= HeadingLevel::H2)
        .collect();
    let named: Vec<usize> = (0..headings.len())
        .filter(|&at| headings[at].text == version)
        .collect();
    let [at] = named[..] else {
        return Err(format!(
            "{NOTES} has {} sections `{version}` rather than one",
            named.len()
        ));
    };
    let end = headings
        .get(at + 1)
        .map_or(notes.len(), |next| next.range.start);
    let section = notes[headings[at].range.end..end].trim();
    if section.is_empty() {
        return Err(format!("{NOTES} says nothing of `{version}`"));
    }
    let contents = Contents::of(section);
    if !contents.html.is_empty() {
        return Err(format!(
            "the notes of `{version}` hold HTML, whose links are not checked; write Markdown"
        ));
    }
    // GitHub shows the section on a page of its own.
    match contents
        .links
        .iter()
        .find(|(_, _, link)| !is_external(link))
    {
        Some((_, _, link)) => Err(format!(
            "the notes of `{version}` link to `{link}`, which leads nowhere from a release's page; write the whole URL"
        )),
        None => Ok(section),
    }
}

/// GitHub's answer at `path` of its API.
fn github<T: DeserializeOwned>(path: &str) -> Result<T, Box<dyn Error>> {
    let output = Command::new("gh").args(["api", path]).output()?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        return Err(format!("gh api {path}: {reason}").into());
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("gh api {path} answered something else: {error}").into())
}

/// Refuses `commit` unless the last CI run of its push to `main` succeeded.
fn require_ci(repository: &str, commit: &str) -> Result<(), Box<dyn Error>> {
    let runs: Runs = github(&format!(
        "repos/{repository}/actions/workflows/ci.yml/runs?event=push&head_sha={commit}&per_page=100"
    ))?;
    let run = runs
        .workflow_runs
        .into_iter()
        .filter(|run| run.event == "push" && run.head_branch == "main" && run.head_sha == commit)
        .max_by_key(|run| run.id)
        .ok_or_else(|| format!("CI never ran for a push of {commit} to main"))?;
    match (&*run.status, run.conclusion.as_deref()) {
        ("completed", Some("success")) => Ok(()),
        (status, conclusion) => Err(format!(
            "CI run {} of {commit} is {status}, and its conclusion is {}",
            run.id,
            conclusion.unwrap_or("not known")
        )
        .into()),
    }
}

fn require_unused(repository: &str, tag: &str) -> Result<(), Box<dyn Error>> {
    let references: Vec<Reference> =
        github(&format!("repos/{repository}/git/matching-refs/tags/{tag}"))?;
    let asked = format!("refs/tags/{tag}");
    for Reference { name } in references {
        if name == asked {
            return Err(format!("the tag `{tag}` exists already").into());
        }
        if !name.starts_with(&asked) {
            return Err(format!("asked for `{asked}`, GitHub answered `{name}`").into());
        }
    }
    Ok(())
}

/// Prints the tag, title and notes of the release of `commit`, as outputs of a
/// GitHub Actions step.
///
/// # Errors
///
/// When CI did not pass for `commit` on the `main` branch of the GitHub
/// `repository`, the workspace's version has no release notes or a tag already,
/// or any of this cannot be told.
pub fn check(repository: &str, commit: &str) -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    let version = version(&workspace)?;
    let tag = tag(&version);
    let notes = fs::read_to_string(workspace.root().join(NOTES))?;
    let notes = section(&notes, &version)?;
    require_ci(repository, commit)?;
    require_unused(repository, &tag)?;
    println!("tag={tag}");
    println!("title=Parallax Rust {version}");
    // No commit holds its own hash, so the notes never hold this delimiter.
    println!("notes<<{commit}\n{notes}\n{commit}");
    Ok(ExitCode::SUCCESS)
}

/// Builds the guide's first application on the crates of `tag` in the Git
/// repository at `url`.
///
/// # Errors
///
/// When Cargo takes any of the crates from elsewhere than `commit` of `tag`, or
/// the application does not build.
pub fn build(url: &str, tag: &str, commit: &str) -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    let application = Application::of_the_guide(workspace.root(), |name| {
        format!("{name} = {{ git = {url:?}, tag = {tag:?} }}")
    })?;
    application.fetch()?;
    let released = format!("git+{url}?tag={tag}#{commit}");
    let others: Vec<String> = application
        .unregistered()?
        .into_iter()
        .filter(|package| package.source.as_ref() != Some(&released))
        .map(|Locked { name, source }| {
            format!("{name} from {}", source.as_deref().unwrap_or("a path"))
        })
        .collect();
    if !others.is_empty() {
        return Err(format!("{} rather than from {released}", others.join(", ")).into());
    }
    application.build(workspace.root())?;
    println!("The guide's first application builds from `{tag}`, at {commit}.");
    Ok(ExitCode::SUCCESS)
}
