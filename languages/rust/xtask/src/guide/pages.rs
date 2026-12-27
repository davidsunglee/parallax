//! The example blocks of a Markdown page: the lines between
//! `<!-- example: <id> -->` and `<!-- /example -->`.

use std::collections::BTreeMap;
use std::fmt;

use super::regions::is_id;

const CLOSE: &str = "<!-- /example -->";

/// What is wrong at `line` of a page.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Fault {
    pub(crate) line: usize,
    pub(crate) reason: Reason,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    Malformed,
    Nested,
    Unopened,
    Unclosed,
    Unknown {
        id: String,
    },
    /// The example holds a line that would end its block.
    EndsBlock {
        id: String,
    },
    UnmarkedRust,
    InsideFence,
    UnclosedFence,
}

impl fmt::Display for Fault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: ", self.line)?;
        match &self.reason {
            Reason::Malformed => write!(
                formatter,
                "a marker is a line of its own, `<!-- example: <id> -->` or `{CLOSE}`, whose id is lowercase letters, digits and hyphens"
            ),
            Reason::Nested => formatter.write_str("an example block opens inside another"),
            Reason::Unopened => formatter.write_str("a closing marker follows no opening one"),
            Reason::Unclosed => formatter.write_str("the example block is never closed"),
            Reason::Unknown { id } => write!(formatter, "no test marks an example `{id}`"),
            Reason::EndsBlock { id } => write!(
                formatter,
                "the example `{id}` holds a line that would end its block"
            ),
            Reason::UnmarkedRust => {
                formatter.write_str("Rust code outside an example block, which no test runs")
            }
            Reason::InsideFence => formatter.write_str("a marker stands inside a code fence"),
            Reason::UnclosedFence => formatter.write_str("the code fence is never closed"),
        }
    }
}

enum Marker<'l> {
    Open(&'l str),
    Close,
    Malformed,
}

/// The marker `line` spells or was meant to spell.
fn marker(line: &str) -> Option<Marker<'_>> {
    let id = line
        .strip_prefix("<!-- example: ")
        .and_then(|rest| rest.strip_suffix(" -->"));
    match id {
        Some(id) if is_id(id) => Some(Marker::Open(id)),
        _ if line == CLOSE => Some(Marker::Close),
        _ => line
            .match_indices("<!--")
            .any(|(at, opening)| {
                line[at + opening.len()..]
                    .trim_start()
                    .trim_start_matches('/')
                    .trim_start()
                    .to_ascii_lowercase()
                    .strip_prefix("example")
                    .is_some_and(|rest| !rest.starts_with(|next: char| next.is_alphanumeric()))
            })
            .then_some(Marker::Malformed),
    }
}

/// A code fence: its character, how many it has, and what follows them.
struct Fence<'l> {
    character: char,
    length: usize,
    info: &'l str,
}

impl Fence<'_> {
    fn closes(&self, opened: &Fence<'_>) -> bool {
        self.character == opened.character && self.length >= opened.length && self.info.is_empty()
    }
}

/// The fence `line` opens or closes, inside a quotation or a list item or not.
fn fence(line: &str) -> Option<Fence<'_>> {
    let content = line
        .trim_start_matches(|character: char| {
            character.is_ascii_digit() || " \t>-*+.)".contains(character)
        })
        .trim_end();
    let character = content
        .chars()
        .next()
        .filter(|first| "`~".contains(*first))?;
    let info = content.trim_start_matches(character);
    let length = content.len() - info.len();
    (length >= 3 && !(character == '`' && info.contains('`'))).then_some(Fence {
        character,
        length,
        info,
    })
}

fn is_rust(info: &str) -> bool {
    info.split(|character: char| !character.is_alphanumeric())
        .find(|word| !word.is_empty())
        .is_some_and(|language| ["rust", "rs"].contains(&language.to_ascii_lowercase().as_str()))
}

/// What the lines so far leave open, and the line that opened it.
enum State<'p> {
    Prose,
    Block { line: usize },
    Fence { line: usize, opened: Fence<'p> },
}

fn block(id: &str, code: &str, newline: &str) -> Result<String, Reason> {
    if code
        .lines()
        .any(|line| fence(line).is_some() || marker(line).is_some())
    {
        return Err(Reason::EndsBlock { id: id.to_owned() });
    }
    let code = code.replace('\n', newline);
    Ok(format!("```rust{newline}{code}{newline}```{newline}"))
}

/// `page` with each example block holding the code `examples` has for its id,
/// and how many blocks there are. Every other line is kept as it is.
///
/// # Errors
///
/// Everything that is wrong with the page's markers and fences.
pub(crate) fn expand(
    page: &str,
    examples: &BTreeMap<&str, &str>,
) -> Result<(String, usize), Vec<Fault>> {
    let mut expanded = String::with_capacity(page.len());
    let mut faults = Vec::new();
    let mut blocks = 0;
    let mut state = State::Prose;
    for (index, whole) in page.split_inclusive('\n').enumerate() {
        let line = index + 1;
        let content = whole.trim_end_matches(['\r', '\n']);
        let mut fail = |reason| faults.push(Fault { line, reason });
        let marker = marker(content);
        if !matches!((&state, &marker), (State::Block { .. }, None)) {
            expanded.push_str(whole);
        }
        state = match (state, marker) {
            (state, Some(Marker::Malformed)) => {
                fail(Reason::Malformed);
                state
            }
            (state @ State::Fence { .. }, Some(_)) => {
                fail(Reason::InsideFence);
                state
            }
            (state, Some(Marker::Open(id))) => {
                if matches!(state, State::Block { .. }) {
                    fail(Reason::Nested);
                }
                blocks += 1;
                let newline = Some(&whole[content.len()..])
                    .filter(|newline| !newline.is_empty())
                    .unwrap_or("\n");
                match examples
                    .get(id)
                    .ok_or_else(|| Reason::Unknown { id: id.to_owned() })
                    .and_then(|code| block(id, code, newline))
                {
                    Ok(block) => expanded.push_str(&block),
                    Err(reason) => fail(reason),
                }
                State::Block { line }
            }
            (State::Block { .. }, Some(Marker::Close)) => State::Prose,
            (state, Some(Marker::Close)) => {
                fail(Reason::Unopened);
                state
            }
            (State::Prose, None) => match fence(content) {
                Some(opened) => {
                    if is_rust(opened.info) {
                        fail(Reason::UnmarkedRust);
                    }
                    State::Fence { line, opened }
                }
                None => State::Prose,
            },
            (State::Fence { opened, .. }, None)
                if fence(content).is_some_and(|fence| fence.closes(&opened)) =>
            {
                State::Prose
            }
            (state @ (State::Block { .. } | State::Fence { .. }), None) => state,
        };
    }
    match state {
        State::Prose => {}
        State::Block { line } => faults.push(Fault {
            line,
            reason: Reason::Unclosed,
        }),
        State::Fence { line, .. } => faults.push(Fault {
            line,
            reason: Reason::UnclosedFence,
        }),
    }
    if faults.is_empty() {
        Ok((expanded, blocks))
    } else {
        Err(faults)
    }
}
