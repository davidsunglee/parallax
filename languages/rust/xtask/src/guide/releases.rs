//! The releases a page's manifests take the Parallax crates from.

use std::fmt;

use pulldown_cmark::CodeBlockKind;
use toml::{Table, Value};

use super::markdown::Contents;
use super::pages::{Fault, Reason};
use super::regions::line_of;

/// The keys of a dependency that say nothing of where it is taken from.
const OPTIONS: [&str; 3] = ["default-features", "features", "optional"];

/// The repository and the tag of it a crate is taken from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Release {
    git: String,
    pub(super) tag: String,
}

impl fmt::Display for Release {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}` at `{}`", self.git, self.tag)
    }
}

/// The release `dependency` names, if that and options are all it states.
fn release(dependency: &Value) -> Option<Release> {
    let stated = dependency.as_table()?;
    let text = |key| stated.get(key)?.as_str().map(str::to_owned);
    stated
        .keys()
        .all(|key| ["git", "tag"].contains(&&**key) || OPTIONS.contains(&&**key))
        .then_some(Release {
            git: text("git")?,
            tag: text("tag")?,
        })
}

/// Each Parallax crate `table` names, and the release it is taken from if it is
/// written as a page may show it: under its own name, in a table that
/// `is_shown`, which is `[dependencies]` or no table at all. Cargo reads a
/// source from other places too, and there a crate has none. A feature takes a
/// crate from nowhere.
fn crates(table: &Table, is_shown: bool, found: &mut Vec<(String, Option<Release>)>) {
    for (key, value) in table {
        let package = match value {
            Value::String(package) if key == "package" => package,
            _ => key,
        };
        if package == "parallax" || package.starts_with("parallax-") {
            let release = release(value).filter(|_| is_shown);
            found.push((package.clone(), release));
        } else if let Value::Table(table) = value
            && key != "features"
        {
            crates(table, is_shown && key == "dependencies", found);
        }
    }
}

/// What keeps the manifests of a page from taking every Parallax crate from
/// `first`, which is the release of the first one, on this page or an earlier.
pub(crate) fn mismatched(contents: &Contents<'_>, first: &mut Option<Release>) -> Vec<Fault> {
    let mut faults = Vec::new();
    let manifests = contents.code_blocks.iter().filter(
        |code| matches!(&code.kind, CodeBlockKind::Fenced(language) if &**language == "toml"),
    );
    for manifest in manifests {
        let line = line_of(contents.page, manifest.range.start);
        let mut found = Vec::new();
        match manifest.text.parse() {
            Ok(table) => crates(&table, true, &mut found),
            Err(error) => faults.push(Fault {
                line,
                reason: Reason::InvalidToml(error.message().to_owned()),
            }),
        }
        for (package, release) in found {
            let reason = match (release, &*first) {
                (None, _) => Reason::Unpinned { package },
                (Some(release), None) => {
                    *first = Some(release);
                    continue;
                }
                (Some(release), Some(first)) if release == *first => continue,
                (Some(release), Some(first)) => Reason::OtherRelease {
                    package,
                    release,
                    first: first.clone(),
                },
            };
            faults.push(Fault { line, reason });
        }
    }
    faults
}
