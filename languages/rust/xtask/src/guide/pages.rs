//! The example blocks of a Markdown page: the lines between
//! `<!-- example: <id> -->` and `<!-- /example -->`.

use std::fmt;
use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};

use super::regions::{Marker, Unpaired, line_of, marker, paired};

/// The languages of the code a page shows that no test holds.
const OTHERS: [&str; 5] = ["bash", "json", "sql", "text", "toml"];

/// What is wrong at `line` of a page.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Fault {
    pub(crate) line: usize,
    pub(crate) reason: Reason,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// HTML that is no marker.
    Html,
    Unpaired(Unpaired),
    Unknown {
        id: String,
    },
    /// The example holds what would end the fence around it.
    EndsFence {
        id: String,
    },
    UnmarkedCode,
    UnclosedFence,
}

impl fmt::Display for Fault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: ", self.line)?;
        match &self.reason {
            Reason::Html => formatter.write_str(
                "the only HTML of a page is its markers, each an unindented line of its own that reads `<!-- example: <id> -->` or `<!-- /example -->`, whose id is lowercase letters, digits and hyphens",
            ),
            Reason::Unpaired(unpaired) => unpaired.fmt(formatter),
            Reason::Unknown { id } => write!(formatter, "no test marks an example `{id}`"),
            Reason::EndsFence { id } => write!(
                formatter,
                "the example `{id}` holds three backticks, which would end its block"
            ),
            Reason::UnmarkedCode => write!(
                formatter,
                "a code block outside an example; put Rust between markers, and fence other code as `{}`",
                OTHERS.join("`, `")
            ),
            Reason::UnclosedFence => formatter.write_str("the code fence is never closed"),
        }
    }
}

/// Whether the fenced block `source` ends with the fence that opens it.
fn is_closed(source: &str) -> bool {
    let character = if source.starts_with('~') { '~' } else { '`' };
    let info = source.trim_start_matches(character);
    let fence = &source[..source.len() - info.len()];
    let last = source.trim_end().rsplit_once('\n');
    last.is_some_and(|(_, last)| last.ends_with(fence))
}

/// The marker the HTML at `offset` of `page` is, with the bytes of its line.
fn marker_at(page: &str, offset: usize) -> Option<(Range<usize>, Marker)> {
    let start = page[..offset].rfind('\n').map_or(0, |end| end + 1);
    let line = page[start..].split_inclusive('\n').next()?;
    let words = line
        .trim_end()
        .strip_prefix("<!-- ")?
        .strip_suffix(" -->")?;
    Some((start..start + line.len(), marker(words)?))
}

/// `page` with each example block holding the code `code_of` answers for its
/// id, and how many blocks there are. Every other line is kept as it is.
///
/// # Errors
///
/// Everything that is wrong with the page's markers and code blocks.
pub(crate) fn expand<'e>(
    page: &str,
    code_of: impl Fn(&str) -> Option<&'e str>,
) -> Result<(String, usize), Vec<Fault>> {
    let mut markers = Vec::new();
    let mut code_blocks = Vec::new();
    let mut faults = Vec::new();
    let fault = |at, reason| Fault {
        line: line_of(page, at),
        reason,
    };
    // Of what GitHub adds to CommonMark, only a footnote is one more place a
    // code block can stand.
    for (event, range) in Parser::new_ext(page, Options::ENABLE_FOOTNOTES).into_offset_iter() {
        match event {
            Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                match marker_at(page, range.start) {
                    Some(marker) => markers.push(marker),
                    None => faults.push(fault(range.start, Reason::Html)),
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => code_blocks.push((kind, range)),
            _ => {}
        }
    }
    let (examples, unpaired) = paired(page, markers);
    faults.extend(unpaired.into_iter().map(|(line, unpaired)| Fault {
        line,
        reason: Reason::Unpaired(unpaired),
    }));
    let is_replaced = |at| examples.iter().any(|example| example.between.contains(&at));
    faults.extend(
        code_blocks
            .into_iter()
            .filter(|(_, range)| !is_replaced(range.start))
            .filter_map(|(kind, range)| {
                let reason = match kind {
                    CodeBlockKind::Fenced(info) if OTHERS.contains(&&*info) => {
                        (!is_closed(&page[range.clone()])).then_some(Reason::UnclosedFence)
                    }
                    _ => Some(Reason::UnmarkedCode),
                };
                reason.map(|reason| fault(range.start, reason))
            }),
    );
    let mut expanded = String::with_capacity(page.len());
    let mut kept = 0;
    for example in &examples {
        let opening = &page[kept..example.between.start];
        expanded.push_str(opening);
        kept = example.between.end;
        let id = example.id.clone();
        let block = match code_of(&id) {
            None => Err(Reason::Unknown { id }),
            Some(code) if code.contains("```") => Err(Reason::EndsFence { id }),
            Some(code) => Ok(format!("```rust\n{code}\n```\n")),
        };
        match block {
            Ok(block) if opening.ends_with("\r\n") => {
                expanded.push_str(&block.replace('\n', "\r\n"));
            }
            Ok(block) => expanded.push_str(&block),
            Err(reason) => faults.push(Fault {
                line: example.line,
                reason,
            }),
        }
    }
    expanded.push_str(&page[kept..]);
    if faults.is_empty() {
        Ok((expanded, examples.len()))
    } else {
        faults.sort_by_key(|fault| fault.line);
        Err(faults)
    }
}
