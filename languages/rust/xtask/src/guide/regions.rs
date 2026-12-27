//! The examples a test source marks: the lines between `// example: <id>` and
//! `// /example`, inside a test function that every run of its class executes.
//!
//! A package outside this crate can include this file by path, so it names
//! nothing else of the crate.

use std::fmt;
use std::ops::Range;

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};

const CLOSE: &str = "// /example";
const OPEN: &str = "// example: ";

/// The attributes that make a function a test.
const TESTS: [&str; 2] = ["test", "tokio::test"];
/// The attributes that change neither whether a test runs nor what it runs,
/// unless a lint one silences [`UNCALLED`].
const NEUTRAL: [&str; 3] = ["doc", "allow", "expect"];
const CONDITIONAL: [&str; 2] = ["cfg", "cfg_attr"];
/// The lints that refuse an item the test declares and never calls, which is
/// what holds a function in an example to being run.
const UNCALLED: [&str; 2] = ["dead_code", "unused"];

/// One example: its code without the indentation its lines share.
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
    Unlexable(String),
    Malformed,
    Nested,
    Unopened,
    Unclosed,
    Empty,
    OutsideTest,
    InsideBlock,
    SplitsStatement,
    MayBeSkipped(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: ", self.line)?;
        match &self.reason {
            Reason::Unlexable(reason) => write!(formatter, "no Rust tokens: {reason}"),
            Reason::Malformed => write!(
                formatter,
                "a marker is a line of its own, `{OPEN}<id>` or `{CLOSE}`, whose id is lowercase letters, digits and hyphens"
            ),
            Reason::Nested => formatter.write_str("an example opens inside another"),
            Reason::Unopened => formatter.write_str("a closing marker follows no opening one"),
            Reason::Unclosed => formatter.write_str("the example is never closed"),
            Reason::Empty => formatter.write_str("the example holds no code"),
            Reason::OutsideTest => formatter.write_str(
                "the example is not inside one `#[test]` or `#[tokio::test]` function at the top level of its file",
            ),
            Reason::InsideBlock => formatter
                .write_str("a marker stands inside a block or group of the test, not among its own statements"),
            Reason::SplitsStatement => {
                formatter.write_str("a marker stands inside a statement, not between two")
            }
            Reason::MayBeSkipped(by) => {
                write!(formatter, "{by} may keep the example from running")
            }
        }
    }
}

/// Whether `id` can name an example.
pub(crate) fn is_id(id: &str) -> bool {
    !id.starts_with('-')
        && !id.is_empty()
        && id
            .chars()
            .all(|character| matches!(character, 'a'..='z' | '0'..='9' | '-'))
}

enum MarkerKind {
    Open(String),
    Close,
    Malformed,
}

/// A marker, or a comment that resembles one, and the bytes it takes.
struct Marker {
    kind: MarkerKind,
    span: Range<usize>,
}

/// An opening marker's id, and the two markers' bytes.
struct Pair {
    id: String,
    open: Range<usize>,
    close: Range<usize>,
}

/// A function at the top level of a file: its attributes and its body.
struct Function {
    attributes: Vec<Group>,
    body: Group,
}

/// The items of a file this reads.
struct File {
    /// The file's own attributes.
    attributes: Vec<Group>,
    functions: Vec<Function>,
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

fn bytes(token: &TokenTree) -> Range<usize> {
    token.span().byte_range()
}

/// The bytes of each literal of `stream`, in source order. Documentation, whose
/// tokens carry the bytes of its comment, is none.
fn literals(text: &str, stream: TokenStream) -> Vec<Range<usize>> {
    stream
        .into_iter()
        .flat_map(|token| match token {
            TokenTree::Group(group) => literals(text, group.stream()),
            TokenTree::Literal(literal) => vec![literal.span().byte_range()],
            _ => Vec::new(),
        })
        .filter(|literal| !text[literal.start..].starts_with('/'))
        .collect()
}

/// The length of the block comment `text` starts with, those nested in it
/// included.
fn block_comment(text: &str) -> usize {
    let mut depth = 0_usize;
    let mut at = 0;
    while at < text.len() {
        let rest = &text.as_bytes()[at..];
        if rest.starts_with(b"/*") {
            depth += 1;
            at += 2;
        } else if rest.starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    text.len()
}

/// The bytes of each `//` comment of `text`, given those of its literals.
fn line_comments(text: &str, literals: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut literals = literals.iter().peekable();
    let mut comments = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text.as_bytes()[at..];
        if let Some(literal) = literals.next_if(|literal| literal.start == at) {
            at = literal.end;
        } else if rest.starts_with(b"//") {
            let end = text[at..].find('\n').map_or(text.len(), |line| at + line);
            comments.push(at..end);
            at = end;
        } else if rest.starts_with(b"/*") {
            at += block_comment(&text[at..]);
        } else {
            at += 1;
        }
    }
    comments
}

/// Whether `comment` was meant as a marker, however it is spelled.
fn resembles_marker(comment: &str) -> bool {
    let words = comment.trim_start_matches(['/', '!', ' ', '\t']);
    words
        .split_at_checked("example".len())
        .is_some_and(|(word, rest)| {
            word.eq_ignore_ascii_case("example")
                && (rest.trim_start().starts_with(':')
                    || comment[2..].contains(&format!("/{word}")))
        })
}

fn marker(text: &str, span: Range<usize>) -> Option<Marker> {
    let comment = text[span.clone()].trim_end();
    let alone = text[..span.start]
        .rsplit('\n')
        .next()
        .is_some_and(|before| before.trim().is_empty());
    let kind = match comment.strip_prefix(OPEN) {
        Some(id) if alone && is_id(id) => MarkerKind::Open(id.to_owned()),
        _ if alone && comment == CLOSE => MarkerKind::Close,
        _ if resembles_marker(comment) => MarkerKind::Malformed,
        _ => return None,
    };
    Some(Marker { kind, span })
}

/// Each opening marker with the closing one after it, and what the others
/// break.
fn paired(text: &str, markers: Vec<Marker>) -> (Vec<Pair>, Vec<Refusal>) {
    let refusal = |span: &Range<usize>, reason| Refusal {
        line: line_of(text, span.start),
        reason,
    };
    let mut pairs = Vec::new();
    let mut refusals = Vec::new();
    let mut opened: Option<(String, Range<usize>)> = None;
    for Marker { kind, span } in markers {
        match (kind, opened.take()) {
            (MarkerKind::Malformed, before) => {
                refusals.push(refusal(&span, Reason::Malformed));
                opened = before;
            }
            (MarkerKind::Open(id), before) => {
                refusals.extend(before.map(|_| refusal(&span, Reason::Nested)));
                opened = Some((id, span));
            }
            (MarkerKind::Close, Some((id, open))) => pairs.push(Pair {
                id,
                open,
                close: span,
            }),
            (MarkerKind::Close, None) => refusals.push(refusal(&span, Reason::Unopened)),
        }
    }
    refusals.extend(opened.map(|(_, open)| refusal(&open, Reason::Unclosed)));
    (pairs, refusals)
}

/// The path an attribute's group names, as `tokio::test`.
fn attribute_path(group: &Group) -> String {
    group
        .stream()
        .into_iter()
        .take_while(|token| match token {
            TokenTree::Ident(_) => true,
            TokenTree::Punct(punct) => punct.as_char() == ':',
            _ => false,
        })
        .map(|token| token.to_string())
        .collect()
}

fn is_punct(token: &TokenTree, wanted: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == wanted)
}

fn is_word(token: &TokenTree, wanted: &str) -> bool {
    matches!(token, TokenTree::Ident(name) if name == wanted)
}

/// Whether `attribute` silences a lint of [`UNCALLED`].
fn hides_uncalled(attribute: &Group) -> bool {
    ["allow", "expect"].contains(&attribute_path(attribute).as_str())
        && attribute.stream().into_iter().any(|token| {
            matches!(token, TokenTree::Group(lints) if lints
                .stream()
                .into_iter()
                .any(|lint| UNCALLED.iter().any(|uncalled| is_word(&lint, uncalled))))
        })
}

/// The inner and the outer attributes `item` starts with, and what follows
/// them.
fn split_attributes(item: &[TokenTree]) -> (Vec<Group>, Vec<Group>, &[TokenTree]) {
    let mut inner = Vec::new();
    let mut outer = Vec::new();
    let mut rest = item;
    loop {
        match rest {
            [pound, TokenTree::Group(group), after @ ..]
                if is_punct(pound, '#') && group.delimiter() == Delimiter::Bracket =>
            {
                outer.push(group.clone());
                rest = after;
            }
            [pound, bang, TokenTree::Group(group), after @ ..]
                if is_punct(pound, '#')
                    && is_punct(bang, '!')
                    && group.delimiter() == Delimiter::Bracket =>
            {
                inner.push(group.clone());
                rest = after;
            }
            _ => return (inner, outer, rest),
        }
    }
}

fn is_brace(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
}

/// The body of the function `item` declares, if it declares one.
fn function_body(item: &[TokenTree]) -> Option<&Group> {
    let declares = item
        .windows(2)
        .any(|pair| is_word(&pair[0], "fn") && matches!(pair[1], TokenTree::Ident(_)));
    match item.last() {
        Some(TokenTree::Group(body)) if declares && body.delimiter() == Delimiter::Brace => {
            Some(body)
        }
        _ => None,
    }
}

fn file(stream: TokenStream) -> File {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let items: Vec<_> = tokens
        .split_inclusive(|token| is_punct(token, ';') || is_brace(token))
        .map(split_attributes)
        .collect();
    File {
        functions: items
            .iter()
            .filter_map(|(_, outer, item)| {
                function_body(item).map(|body| Function {
                    attributes: outer.clone(),
                    body: body.clone(),
                })
            })
            .collect(),
        attributes: items.into_iter().flat_map(|(inner, _, _)| inner).collect(),
    }
}

/// The first attribute in `tokens`, at any depth, under which code may not be
/// compiled or may go uncalled unseen.
fn hiding_attribute(tokens: &[TokenTree]) -> Option<Group> {
    tokens.iter().enumerate().find_map(|(index, token)| {
        let TokenTree::Group(group) = token else {
            return None;
        };
        let is_attribute = group.delimiter() == Delimiter::Bracket
            && index
                .checked_sub(1)
                .is_some_and(|before| is_punct(&tokens[before], '#'));
        if is_attribute
            && (CONDITIONAL.contains(&attribute_path(group).as_str()) || hides_uncalled(group))
        {
            return Some(group.clone());
        }
        hiding_attribute(&group.stream().into_iter().collect::<Vec<_>>())
    })
}

fn holds_return(tokens: &[TokenTree]) -> bool {
    tokens.iter().any(|token| match token {
        TokenTree::Group(group) => holds_return(&group.stream().into_iter().collect::<Vec<_>>()),
        _ => is_word(token, "return"),
    })
}

/// Whether a statement of a block ends with `before` and none goes on in
/// `after`.
fn between_statements(before: &[TokenTree], after: &[TokenTree]) -> bool {
    let ended = before
        .last()
        .is_none_or(|token| is_punct(token, ';') || is_brace(token));
    after.first().is_none_or(|next| {
        ended && !is_punct(next, '.') && !is_punct(next, '?') && !is_word(next, "else")
    })
}

/// What keeps the lines between `pair` from being code every run of a test
/// executes.
fn obstacle(file: &File, pair: &Pair) -> Option<Reason> {
    let holds = |range: Range<usize>, marker: &Range<usize>| {
        range.start < marker.start && marker.end < range.end
    };
    let Some(function) = file.functions.iter().find(|function| {
        let body = function.body.span().byte_range();
        holds(body.clone(), &pair.open)
            && holds(body, &pair.close)
            && function
                .attributes
                .iter()
                .any(|attribute| TESTS.contains(&attribute_path(attribute).as_str()))
    }) else {
        return Some(Reason::OutsideTest);
    };
    let body: Vec<TokenTree> = function.body.stream().into_iter().collect();
    let hiding = file
        .attributes
        .iter()
        .chain(&function.attributes)
        .find(|attribute| {
            let path = attribute_path(attribute);
            let known = TESTS.contains(&path.as_str()) || NEUTRAL.contains(&path.as_str());
            !known || hides_uncalled(attribute)
        })
        .cloned()
        .or_else(|| hiding_attribute(&body));
    if let Some(attribute) = hiding {
        let attribute = attribute.stream();
        return Some(Reason::MayBeSkipped(format!("the attribute `{attribute}`")));
    }
    if body
        .iter()
        .any(|token| holds(bytes(token), &pair.open) || holds(bytes(token), &pair.close))
    {
        return Some(Reason::InsideBlock);
    }
    let split_at = |marker: &Range<usize>| {
        body.split_at(body.partition_point(|token| bytes(token).start < marker.start))
    };
    let (before, from) = split_at(&pair.open);
    let (through, after) = split_at(&pair.close);
    if before.len() == through.len() {
        Some(Reason::Empty)
    } else if !between_statements(before, from) || !between_statements(through, after) {
        Some(Reason::SplitsStatement)
    } else if holds_return(before) {
        Some(Reason::MayBeSkipped("a `return` before it".to_owned()))
    } else {
        None
    }
}

/// The lines between `pair`, less the indentation they share. A line that
/// starts inside a literal keeps its own, which is part of the value.
fn code(text: &str, literals: &[Range<usize>], pair: &Pair) -> String {
    let start = text[pair.open.end..]
        .find('\n')
        .map_or(text.len(), |line| pair.open.end + line + 1);
    let end = text[..pair.close.start]
        .rfind('\n')
        .map_or(0, |line| line + 1);
    let lines: Vec<(bool, &str)> = text[start..end]
        .split_inclusive('\n')
        .scan(start, |offset, line| {
            let at = *offset;
            *offset += line.len();
            let literal = literals
                .iter()
                .any(|literal| literal.start < at && at < literal.end);
            Some((literal, line.trim_end_matches(['\r', '\n'])))
        })
        .collect();
    let shared = lines
        .iter()
        .filter(|(literal, line)| !literal && !line.trim().is_empty())
        .map(|(_, line)| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    lines
        .into_iter()
        .map(|(literal, line)| {
            if literal {
                line
            } else {
                line.get(shared..).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every example `text`, a Rust source file, marks.
///
/// # Errors
///
/// Every marker that is malformed or unpaired, and every example that a run of
/// the file's tests may not execute whole.
pub(crate) fn regions(text: &str) -> Result<Vec<Region>, Vec<Refusal>> {
    let stream: TokenStream = text.parse().map_err(|error: proc_macro2::LexError| {
        vec![Refusal {
            line: error.span().start().line,
            reason: Reason::Unlexable(error.to_string()),
        }]
    })?;
    let literals = literals(text, stream.clone());
    let markers = line_comments(text, &literals)
        .into_iter()
        .filter_map(|comment| marker(text, comment))
        .collect();
    let (pairs, mut refusals) = paired(text, markers);
    let file = file(stream);
    let mut regions = Vec::new();
    for pair in pairs {
        let line = line_of(text, pair.open.start);
        match obstacle(&file, &pair) {
            Some(reason) => refusals.push(Refusal { line, reason }),
            None => regions.push(Region {
                line,
                code: code(text, &literals, &pair),
                id: pair.id,
            }),
        }
    }
    if refusals.is_empty() {
        Ok(regions)
    } else {
        refusals.sort_by_key(|refusal| refusal.line);
        Err(refusals)
    }
}
