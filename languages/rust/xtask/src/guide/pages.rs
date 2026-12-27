//! The example blocks of a Markdown page: the lines between
//! `<!-- example: <id> -->` and `<!-- /example -->`.

use std::fmt;
use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};

use super::regions::{Marker, Unpaired, line_of, marker, paired, resembles_marker};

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
    /// Rendering would write a block that it refuses to replace.
    Unshowable {
        id: String,
    },
    /// Something other than a rendered block stands between two markers.
    Foreign,
    UnmarkedCode,
    MarkerInCode,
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
            Reason::Unshowable { id } => write!(
                formatter,
                "the example `{id}` holds three backticks or a line that reads as a page's marker, and its block may hold neither"
            ),
            Reason::Foreign => formatter.write_str(
                "between its markers an example holds one block, from a line that reads ```rust to one that reads ```, or nothing; rendering replaces all of it, so move the rest out",
            ),
            Reason::UnmarkedCode => write!(
                formatter,
                "a code block outside an example; put Rust between markers, and fence other code as `{}`",
                OTHERS.join("`, `")
            ),
            Reason::MarkerInCode => formatter.write_str(
                "a code block holds a line that reads as a marker; close the fence before it, or reword the line",
            ),
            Reason::UnclosedFence => formatter.write_str("the code fence is never closed"),
        }
    }
}

/// A code block of a page.
struct Code<'p> {
    kind: CodeBlockKind<'p>,
    range: Range<usize>,
    /// Where the code ends, and the closing fence starts if there is one.
    end: usize,
}

impl Code<'_> {
    /// Why `page` may not show the block outside an example.
    fn obstacle(&self, page: &str) -> Option<Reason> {
        match &self.kind {
            CodeBlockKind::Fenced(info) if OTHERS.contains(&&**info) => {
                let is_closed = page[self.end..self.range.end].contains(['`', '~']);
                (!is_closed).then_some(Reason::UnclosedFence)
            }
            _ => Some(Reason::UnmarkedCode),
        }
    }
}

/// The lines of `text` that read as a page's marker, each by its offset.
fn marker_lines(text: &str) -> impl Iterator<Item = usize> {
    text.split_inclusive('\n')
        .scan(0, |next, line| {
            let at = *next;
            *next += line.len();
            Some((at, line))
        })
        .filter(|(_, line)| resembles_marker(line, "<!--"))
        .map(|(at, _)| at)
}

/// Whether the text `between` two markers is what rendering writes there, or
/// nothing, so that replacing it loses no one's words.
fn is_replaceable(between: &str) -> bool {
    let lines: Vec<&str> = between.trim().lines().collect();
    match lines.as_slice() {
        [] => true,
        ["```rust", code @ .., "```"] => !code.iter().any(|line| line.contains("```")),
        _ => false,
    }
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
/// id, and how many blocks there are. Every line outside the markers is kept as
/// it is, and what stands between them is replaced only if rendering could have
/// written it.
///
/// # Errors
///
/// Everything that is wrong with the page's markers and code blocks.
pub(crate) fn expand<'e>(
    page: &str,
    code_of: impl Fn(&str) -> Option<&'e str>,
) -> Result<(String, usize), Vec<Fault>> {
    let mut markers = Vec::new();
    let mut code_blocks: Vec<Code<'_>> = Vec::new();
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
            Event::Start(Tag::CodeBlock(kind)) => {
                let opening = page[range.clone()].split_inclusive('\n').next();
                code_blocks.push(Code {
                    kind,
                    end: range.start + opening.map_or(0, str::len),
                    range,
                });
            }
            Event::Text(_) => {
                if let Some(code) = code_blocks.last_mut()
                    && range.end <= code.range.end
                {
                    code.end = range.end;
                }
            }
            _ => {}
        }
    }
    let (examples, unpaired) = paired(page, markers);
    faults.extend(unpaired.into_iter().map(|(line, unpaired)| Fault {
        line,
        reason: Reason::Unpaired(unpaired),
    }));
    let is_example = |at| examples.iter().any(|example| example.between.contains(&at));
    for code in &code_blocks {
        let start = code.range.start;
        faults.extend(
            marker_lines(&page[code.range.clone()])
                .map(|at| fault(start + at, Reason::MarkerInCode)),
        );
        if !is_example(start) {
            faults.extend(code.obstacle(page).map(|reason| fault(start, reason)));
        }
    }
    let mut expanded = String::with_capacity(page.len());
    let mut kept = 0;
    for example in &examples {
        let opening = &page[kept..example.between.start];
        expanded.push_str(opening);
        kept = example.between.end;
        if !is_replaceable(&page[example.between.clone()]) {
            faults.push(Fault {
                line: example.line,
                reason: Reason::Foreign,
            });
        }
        let id = example.id.clone();
        let block = match code_of(&id) {
            None => Err(Reason::Unknown { id }),
            Some(code) if code.contains("```") || marker_lines(code).next().is_some() => {
                Err(Reason::Unshowable { id })
            }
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
