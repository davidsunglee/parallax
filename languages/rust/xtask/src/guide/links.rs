//! The links of a page to files of the repository.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};

use pulldown_cmark::{Event, Tag, TagEnd};

use super::pages::{Fault, Reason, events};
use super::regions::line_of;

/// What stands where a link points.
pub(crate) enum Target {
    Missing,
    Markdown(String),
    /// A directory, or a file of another kind.
    Other,
}

/// The fragments by which GitHub names the headings of `markdown`.
fn fragments(markdown: &str) -> BTreeSet<String> {
    let mut fragments = BTreeSet::new();
    let mut heading: Option<String> = None;
    for (event, _) in events(markdown) {
        match (event, &mut heading) {
            (Event::Start(Tag::Heading { .. }), _) => heading = Some(String::new()),
            (Event::Text(text) | Event::Code(text), Some(heading)) => heading.push_str(&text),
            (Event::SoftBreak, Some(heading)) => heading.push(' '),
            (Event::End(TagEnd::Heading(_)), _) => {
                let name: String = heading
                    .take()
                    .unwrap_or_default()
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
            _ => {}
        }
    }
    fragments
}

/// Whether `link` leads outside the repository, as one with a scheme does.
fn is_external(link: &str) -> bool {
    link.split(['/', '#'])
        .next()
        .is_some_and(|start| start.contains(':'))
}

/// Each link of `page`, with its line.
fn links(page: &str) -> impl Iterator<Item = (usize, String)> {
    events(page).filter_map(|(event, range)| match event {
        Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
            Some((line_of(page, range.start), dest_url.into_string()))
        }
        _ => None,
    })
}

/// Each link of `pages` that leads to no file of the repository, or to no
/// heading of the Markdown file it leads to. `target` answers what stands at a
/// path relative to the workspace root, and is asked once for each. What a link
/// with a scheme leads to is not looked at.
///
/// # Errors
///
/// Those of `target`.
pub(crate) fn broken(
    pages: &BTreeMap<PathBuf, String>,
    target: impl Fn(&Path) -> Result<Target, Box<dyn Error>>,
) -> Result<Vec<(&Path, Fault)>, Box<dyn Error>> {
    let mut known: BTreeMap<PathBuf, Option<BTreeSet<String>>> = BTreeMap::new();
    let mut broken = Vec::new();
    for (page, text) in pages {
        for (line, link) in links(text).filter(|(_, link)| !is_external(link)) {
            let (file, fragment) = link.split_once('#').unzip();
            let path = match file.unwrap_or(&link) {
                "" => page.clone(),
                file => page.with_file_name(file),
            };
            let headings = match known.entry(path) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let headings = match target(entry.key())? {
                        Target::Missing => None,
                        Target::Markdown(text) => Some(fragments(&text)),
                        Target::Other => Some(BTreeSet::new()),
                    };
                    entry.insert(headings)
                }
            };
            let reason = match (headings, fragment) {
                (None, _) => Reason::MissingFile { link },
                (Some(headings), Some(fragment)) if !headings.contains(fragment) => {
                    Reason::MissingHeading { link }
                }
                _ => continue,
            };
            broken.push((page.as_path(), Fault { line, reason }));
        }
    }
    Ok(broken)
}
