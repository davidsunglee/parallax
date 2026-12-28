//! The links of a page to files of the repository.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};

use pulldown_cmark::LinkType;

use super::markdown::{Contents, Heading};
use super::pages::{Fault, Reason};
use super::regions::line_of;

/// The workspace's directory in the repository.
const WORKSPACE: &str = "languages/rust";
/// The repository's root, relative to the workspace's.
pub(crate) const REPOSITORY: &str = "../..";

/// What stands where a link points.
pub(crate) enum Target {
    Missing,
    Markdown(String),
    /// A directory, or a file of another kind.
    Other,
}

impl Target {
    /// The fragments a link may name of what stands here, if anything does.
    fn fragments(self) -> Option<BTreeSet<String>> {
        match self {
            Self::Missing => None,
            Self::Markdown(text) => Some(fragments(&Contents::of(&text).headings)),
            Self::Other => Some(BTreeSet::new()),
        }
    }
}

/// The fragments by which GitHub names `headings`, those of one file in order.
fn fragments(headings: &[Heading]) -> BTreeSet<String> {
    let mut fragments = BTreeSet::new();
    for heading in headings {
        let name: String = heading
            .text
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .flat_map(char::to_lowercase)
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        let mut fragment = name.clone();
        let mut earlier = 0;
        while !fragments.insert(fragment) {
            earlier += 1;
            fragment = format!("{name}-{earlier}");
        }
    }
    fragments
}

/// Whether `link` leads outside the repository, as one with a scheme does.
pub(crate) fn is_external(link: &str) -> bool {
    link.split(['/', '#'])
        .next()
        .is_some_and(|start| start.contains(':'))
}

/// The path from the repository's root of the file that `link` of `page` leads
/// to, and the fragment it names there. Only a path relative to the page and
/// inside the repository is followed, and only as it is written: with no query
/// and no escape.
fn destination<'l>(page: &Path, link: &'l str) -> Option<(PathBuf, Option<&'l str>)> {
    if link.starts_with('/') || link.contains(['?', '%']) {
        return None;
    }
    let (file, fragment) = link
        .split_once('#')
        .map_or((link, None), |(file, fragment)| (file, Some(fragment)));
    let mut path = Path::new(WORKSPACE).join(page);
    if !file.is_empty() {
        path.pop();
    }
    for part in file.split('/') {
        match part {
            "" | "." => {}
            ".." => path.pop().then_some(())?,
            name => path.push(name),
        }
    }
    Some((path, fragment))
}

/// Each reference of `pages` that nothing defines, and each link that leads to
/// no file of the repository, or to no heading of the Markdown file it leads
/// to. `target` answers what stands at a path from the repository's root that is
/// no page's, and is asked once for each. What a link with a scheme leads to is
/// not looked at.
///
/// # Errors
///
/// Those of `target`.
pub(crate) fn broken<'p>(
    pages: &BTreeMap<&'p Path, Contents<'_>>,
    target: impl Fn(&Path) -> Result<Target, Box<dyn Error>>,
) -> Result<Vec<(&'p Path, Fault)>, Box<dyn Error>> {
    let mut known: BTreeMap<PathBuf, Option<BTreeSet<String>>> = pages
        .iter()
        .map(|(page, contents)| {
            let path = Path::new(WORKSPACE).join(page);
            (path, Some(fragments(&contents.headings)))
        })
        .collect();
    let mut broken = Vec::new();
    for (page, contents) in pages {
        for (at, link_type, link) in &contents.links {
            let named = link.clone();
            let reason = if matches!(
                link_type,
                LinkType::ReferenceUnknown | LinkType::CollapsedUnknown
            ) {
                Reason::Undefined { label: named }
            } else if is_external(link) {
                continue;
            } else if let Some((path, fragment)) = destination(page, link) {
                let headings = match known.entry(path) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => {
                        let headings = target(entry.key())?.fragments();
                        entry.insert(headings)
                    }
                };
                match (headings, fragment) {
                    (None, _) => Reason::MissingFile { link: named },
                    (Some(headings), Some(fragment)) if !headings.contains(fragment) => {
                        Reason::MissingHeading { link: named }
                    }
                    _ => continue,
                }
            } else {
                Reason::Unfollowed { link: named }
            };
            let line = line_of(contents.page, *at);
            broken.push((*page, Fault { line, reason }));
        }
    }
    Ok(broken)
}
