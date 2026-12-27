//! The releases a page's manifests take the Parallax crates from.

use std::fmt;

use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd};
use toml::{Table, Value};

use super::pages::{Fault, Reason, events};
use super::regions::line_of;

/// The keys of a dependency that say nothing of where it is taken from.
const OPTIONS: [&str; 4] = ["default-features", "features", "optional", "package"];

/// The repository and the tag of it a crate is taken from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Release {
    git: String,
    tag: String,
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

/// Each Parallax crate `table` names a dependency on, in whatever table of it,
/// with the release it is taken from.
fn crates(table: &Table, found: &mut Vec<(String, Option<Release>)>) {
    for (key, value) in table {
        let package = value.get("package").and_then(Value::as_str).unwrap_or(key);
        if package == "parallax" || package.starts_with("parallax-") {
            found.push((package.to_owned(), release(value)));
        } else if let Value::Table(table) = value {
            crates(table, found);
        }
    }
}

/// The code of each `toml` block of `page`, with its line.
fn manifests(page: &str) -> Vec<(usize, String)> {
    let mut manifests = Vec::new();
    let mut manifest: Option<(usize, String)> = None;
    for (event, range) in events(page) {
        match (event, &mut manifest) {
            (Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(language))), _)
                if &*language == "toml" =>
            {
                manifest = Some((line_of(page, range.start), String::new()));
            }
            (Event::Text(text), Some((_, manifest))) => manifest.push_str(&text),
            (Event::End(TagEnd::CodeBlock), _) => manifests.extend(manifest.take()),
            _ => {}
        }
    }
    manifests
}

/// What keeps the manifests of `page` from taking every Parallax crate from
/// `first`, which is the release of the first one, on this page or an earlier.
pub(crate) fn mismatched(page: &str, first: &mut Option<Release>) -> Vec<Fault> {
    let mut faults = Vec::new();
    for (line, manifest) in manifests(page) {
        let mut found = Vec::new();
        match manifest.parse() {
            Ok(table) => crates(&table, &mut found),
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
