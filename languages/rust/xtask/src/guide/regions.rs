//! The examples a test source marks: the lines between `// example: <id>` and
//! `// /example`, which are whole statements of a test function.
//!
//! A package outside this crate can include this file by path, so it names
//! nothing else of the crate.

use std::fmt;
use std::iter::once;
use std::ops::Range;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::parse::Parser;
use syn::spanned::Spanned;
use syn::{Block, File, Item, Stmt};

/// The attributes that make a function a test.
const TESTS: [&str; 2] = ["test", "tokio::test"];
/// The other attributes a test that marks an example may carry, on its file or
/// anywhere in it. None keeps code from compiling or running, and none silences
/// a lint: one that did could hide a function the example never calls.
const ADMITTED: [&str; 4] = ["derive", "doc", "parallax", "tokio::main"];

/// One example: its code without the indentation of its opening marker.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Region {
    pub(crate) id: String,
    /// The line of the opening marker.
    pub(crate) line: usize,
    pub(crate) code: String,
}

/// Why the source marks no example at `line`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) line: usize,
    pub(crate) reason: Reason,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    Unparsable(String),
    Malformed,
    Unpaired(Unpaired),
    OutsideTest,
    NotStatements,
    Attribute(String),
    Return,
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: ", self.line)?;
        match &self.reason {
            Reason::Unparsable(reason) => write!(formatter, "the file does not parse: {reason}"),
            Reason::Malformed => formatter.write_str(
                "a comment that starts with the word `example` is a marker, a line of its own that reads `// example: <id>` or `// /example`, whose id is lowercase letters, digits and hyphens; correct it, or start the comment with another word",
            ),
            Reason::Unpaired(unpaired) => unpaired.fmt(formatter),
            Reason::OutsideTest => formatter.write_str(
                "the example is not inside one `#[test]` or `#[tokio::test]` function at the top level of its file",
            ),
            Reason::NotStatements => formatter.write_str(
                "the lines between the markers, less the indentation of the first marker, are not whole statements of the test's own body; move the markers between statements, and start the later lines of a string at the left margin",
            ),
            Reason::Attribute(attribute) => write!(
                formatter,
                "the test or its file carries the attribute `{attribute}`; beside `{}`, one that marks an example carries only `{}`",
                TESTS.join("` or `"),
                ADMITTED.join("`, `")
            ),
            Reason::Return => formatter.write_str(
                "a `return` before the example may keep it from running; move the example ahead of it",
            ),
        }
    }
}

/// The marker a comment spells.
pub(crate) enum Marker {
    Open(String),
    Close,
}

/// The marker a comment holding `words` spells.
pub(crate) fn marker(words: &str) -> Option<Marker> {
    let is_id = |id: &str| {
        id.starts_with(|first: char| first != '-')
            && id
                .chars()
                .all(|character| matches!(character, 'a'..='z' | '0'..='9' | '-'))
    };
    match words.strip_prefix("example: ") {
        Some(id) => is_id(id).then(|| Marker::Open(id.to_owned())),
        None => (words == "/example").then_some(Marker::Close),
    }
}

/// How a marker lacks the one it pairs with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unpaired {
    Nested,
    Unopened,
    Unclosed,
}

impl fmt::Display for Unpaired {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Nested => "an example opens inside another",
            Self::Unopened => "a closing marker follows no opening one",
            Self::Unclosed => "the example is never closed",
        })
    }
}

/// An opening marker, and the bytes of the lines between it and its closing one.
pub(crate) struct Pair {
    pub(crate) id: String,
    pub(crate) line: usize,
    pub(crate) between: Range<usize>,
}

pub(crate) fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

/// Pairs the markers of `text`, each given with the bytes of its whole line, and
/// finds the lines of those that pair with none.
pub(crate) fn paired(
    text: &str,
    markers: impl IntoIterator<Item = (Range<usize>, Marker)>,
) -> (Vec<Pair>, Vec<(usize, Unpaired)>) {
    let mut pairs = Vec::new();
    let mut unpaired = Vec::new();
    let mut opened: Option<(String, Range<usize>)> = None;
    for (at, marker) in markers {
        let line = line_of(text, at.start);
        match (marker, opened.take()) {
            (Marker::Open(id), before) => {
                unpaired.extend(before.map(|_| (line, Unpaired::Nested)));
                opened = Some((id, at));
            }
            (Marker::Close, Some((id, open))) => pairs.push(Pair {
                id,
                line: line_of(text, open.start),
                between: open.end..at.start,
            }),
            (Marker::Close, None) => unpaired.push((line, Unpaired::Unopened)),
        }
    }
    unpaired.extend(opened.map(|(_, open)| (line_of(text, open.start), Unpaired::Unclosed)));
    (pairs, unpaired)
}

/// Whether a comment on `line`, which `opening` starts, has the word of a marker
/// as its first.
pub(crate) fn resembles_marker(line: &str, opening: &str) -> bool {
    line.match_indices(opening).any(|(at, _)| {
        let word = line[at..]
            .split(|character: char| !character.is_alphanumeric())
            .find(|word| !word.is_empty());
        !line[..at].ends_with(|before: char| !before.is_whitespace())
            && word.is_some_and(|word| word.eq_ignore_ascii_case("example"))
    })
}

/// Every token of `stream`, a group ahead of what it holds.
fn flat(stream: TokenStream) -> Vec<TokenTree> {
    stream
        .into_iter()
        .flat_map(|token| {
            let held = match &token {
                TokenTree::Group(group) => flat(group.stream()),
                _ => Vec::new(),
            };
            once(token).chain(held)
        })
        .collect()
}

fn bytes(spanned: &impl Spanned) -> Range<usize> {
    spanned.span().byte_range()
}

/// The path and the text of each attribute in `range`, those in the input of a
/// macro among them.
fn attributes(tokens: &[TokenTree], range: Range<usize>) -> Vec<(String, String)> {
    let is_punct = |token: &TokenTree, wanted| matches!(token, TokenTree::Punct(punct) if punct.as_char() == wanted);
    tokens
        .iter()
        .enumerate()
        .filter_map(|(index, token)| match token {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Bracket => {
                let mut before = tokens[..index].iter().rev().peekable();
                before.next_if(|token| is_punct(token, '!'));
                let is_attribute = before.next().is_some_and(|token| is_punct(token, '#'));
                is_attribute.then_some(group)
            }
            _ => None,
        })
        .filter(|group| range.contains(&group.span().byte_range().start))
        .map(|group| {
            let path = group
                .stream()
                .into_iter()
                .take_while(|token| matches!(token, TokenTree::Ident(_)) || is_punct(token, ':'))
                .map(|token| token.to_string())
                .collect();
            (path, group.stream().to_string())
        })
        .collect()
}

/// Why the lines `between` two markers, which read as `code`, are not
/// statements of a test that a run executes.
fn obstacle(
    tokens: &[TokenTree],
    file: &File,
    between: &Range<usize>,
    code: &str,
) -> Option<Reason> {
    let function = file.items.iter().find_map(|item| match item {
        Item::Fn(function) => {
            let body = bytes(&function.block);
            (body.start < between.start && between.end < body.end).then_some(function)
        }
        _ => None,
    });
    let Some(function) = function else {
        return Some(Reason::OutsideTest);
    };
    let body = bytes(&function.block);
    let declared = attributes(tokens, bytes(function).start..body.start);
    let is_test = |path: &str| TESTS.contains(&path);
    if !declared.iter().any(|(path, _)| is_test(path)) {
        return Some(Reason::OutsideTest);
    }
    let file_attributes = attributes(
        tokens,
        0..file.items.first().map_or(0, |item| bytes(item).start),
    );
    let foreign = file_attributes
        .into_iter()
        .chain(declared)
        .filter(|(path, _)| !is_test(path))
        .chain(attributes(tokens, body.clone()))
        .find(|(path, _)| !ADMITTED.contains(&path.as_str()));
    if let Some((_, text)) = foreign {
        return Some(Reason::Attribute(text));
    }
    let marked: Vec<&Stmt> = function
        .block
        .stmts
        .iter()
        .filter(|statement| between.contains(&bytes(statement).start))
        .collect();
    let shown = Block::parse_within.parse_str(code).unwrap_or_default();
    if marked.is_empty() || !shown.iter().eq(marked) {
        return Some(Reason::NotStatements);
    }
    tokens
        .iter()
        .any(|token| {
            matches!(token, TokenTree::Ident(word) if word == "return")
                && (body.start..between.start).contains(&bytes(token).start)
        })
        .then_some(Reason::Return)
}

/// The lines of `text` that `pair` holds, less the indentation of its opening
/// marker.
fn code(text: &str, pair: &Pair) -> String {
    let marker = text[..pair.between.start]
        .lines()
        .next_back()
        .unwrap_or_default();
    let indentation = &marker[..marker.len() - marker.trim_start().len()];
    text[pair.between.clone()]
        .lines()
        .map(|line| line.strip_prefix(indentation).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every example `text`, a Rust source file, marks.
///
/// # Errors
///
/// Every marker that is malformed or unpaired, and every example that is not
/// whole statements of a test, or that something this recognizes could keep
/// from running.
pub(crate) fn regions(text: &str) -> Result<Vec<Region>, Vec<Refusal>> {
    let mut markers = Vec::new();
    let mut refusals = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        match line.trim().strip_prefix("// ").and_then(marker) {
            Some(marker) => markers.push((at..at + line.len(), marker)),
            None if resembles_marker(line, "//") => refusals.push(Refusal {
                line: line_of(text, at),
                reason: Reason::Malformed,
            }),
            None => {}
        }
        at += line.len();
    }
    let (pairs, unpaired) = paired(text, markers);
    refusals.extend(unpaired.into_iter().map(|(line, unpaired)| Refusal {
        line,
        reason: Reason::Unpaired(unpaired),
    }));
    let mut regions = Vec::new();
    if !pairs.is_empty() {
        let unparsable = |error: syn::Error| {
            vec![Refusal {
                line: error.span().start().line,
                reason: Reason::Unparsable(error.to_string()),
            }]
        };
        let stream: TokenStream = syn::parse_str(text).map_err(unparsable)?;
        let file: File = syn::parse2(stream.clone()).map_err(unparsable)?;
        let tokens = flat(stream);
        for pair in pairs {
            let code = code(text, &pair);
            match obstacle(&tokens, &file, &pair.between, &code) {
                Some(reason) => refusals.push(Refusal {
                    line: pair.line,
                    reason,
                }),
                None => regions.push(Region {
                    id: pair.id,
                    line: pair.line,
                    code,
                }),
            }
        }
    }
    if refusals.is_empty() {
        Ok(regions)
    } else {
        refusals.sort_by_key(|refusal| refusal.line);
        Err(refusals)
    }
}
