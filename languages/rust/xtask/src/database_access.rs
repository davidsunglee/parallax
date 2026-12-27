//! `check-database-access`: only the `db` fixture crate reaches the test
//! server, and everything else reaches a database through what it issues.
//!
//! Three rules, read from Rust tokens under the crates and the test root:
//!
//! - the `docker` command, by name or by path, and the fixture's state, which
//!   holds the server's address file, are spelled only inside the fixture
//!   crate;
//! - inside `parallax-conformance` and `parallax-case-runner`, only the
//!   conformance binary's root calls `provisioner()`;
//! - no test package and neither of those crates constructs a
//!   `PostgresEndpoint`: each takes its endpoint from its `TestDatabase`. The
//!   programs the usage guide shows are applications, so their one source
//!   constructs its own, from the connection string its `TestDatabase` issues.
//!
//! The fixture crate must still spell each anchor, so a rename there cannot
//! leave a rule guarding nothing. A spelling the tokens do not show, such as
//! a name built by a macro or reached through an alias, stays with review.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use proc_macro2::{Delimiter, Literal, TokenStream, TokenTree};

use crate::topology::rust_sources;
use crate::workspace::Workspace;

/// The fixture crate, relative to the workspace root.
const FIXTURE: &str = "tests/_support/db";
/// The crates that run the corpus on the databases they are given.
const CORPUS_CRATES: [&str; 2] = ["crates/parallax-case-runner", "crates/parallax-conformance"];
/// The conformance binary's root, the one source of [`CORPUS_CRATES`] that may
/// provision a database.
const CONFORMANCE_BINARY: &str = "crates/parallax-conformance/src/main.rs";
/// The programs the usage guide shows, which build their endpoints as an
/// application does.
const GUIDE_PROGRAMS: &str = "tests/api/db/tests/guide.rs";
/// The directories the rules read, relative to the workspace root.
const SCANNED: [&str; 2] = ["crates", "tests"];

/// The command that starts and inspects the server.
const DOCKER: &str = "docker";
/// The name of the fixture's state directory and container prefix, beside
/// which the server's address file is kept.
const FIXTURE_STATE: &str = "parallax-fixture-db";

/// One rule's breach at a line of a file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finding {
    Docker { file: PathBuf, line: usize },
    FixtureState { file: PathBuf, line: usize },
    Provisioner { file: PathBuf, line: usize },
    Endpoint { file: PathBuf, line: usize },
    MissingAnchor { anchor: &'static str },
    Unlexable { file: PathBuf, reason: String },
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Docker { file, line } => write!(
                formatter,
                "{}:{line} runs `docker`, which only the fixture crate may",
                file.display()
            ),
            Self::FixtureState { file, line } => write!(
                formatter,
                "{}:{line} names the fixture's state, which only the fixture crate may",
                file.display()
            ),
            Self::Provisioner { file, line } => write!(
                formatter,
                "{}:{line} calls `provisioner()`, which only the conformance binary's root may",
                file.display()
            ),
            Self::Endpoint { file, line } => write!(
                formatter,
                "{}:{line} constructs a `PostgresEndpoint`; take it from the `TestDatabase`",
                file.display()
            ),
            Self::MissingAnchor { anchor } => write!(
                formatter,
                "the fixture crate no longer spells {anchor}, so its rule guards nothing"
            ),
            Self::Unlexable { file, reason } => {
                write!(
                    formatter,
                    "{} cannot be read as Rust: {reason}",
                    file.display()
                )
            }
        }
    }
}

/// What the rules look for, found at a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spelling {
    Docker,
    FixtureState,
    ProvisionerCall,
    EndpointConstruction,
}

const ANCHORS: [(Spelling, &str); 4] = [
    (Spelling::Docker, "the `docker` command"),
    (Spelling::FixtureState, "its state directory"),
    (Spelling::ProvisionerCall, "`provisioner()`"),
    (Spelling::EndpointConstruction, "`PostgresEndpoint::new`"),
];

/// The text of a string literal, raw or not; `None` for any other literal.
fn string_value(literal: &Literal) -> Option<String> {
    let spelled = literal.to_string();
    let raw = spelled.strip_prefix('r').map(|rest| rest.trim_matches('#'));
    match raw {
        Some(quoted) => quoted
            .strip_prefix('"')?
            .strip_suffix('"')
            .map(str::to_owned),
        None => spelled
            .strip_prefix('"')?
            .strip_suffix('"')
            .map(|escaped| escaped.replace("\\\"", "\"")),
    }
}

/// Whether `value` is the `docker` command, bare or as a path to it.
fn names_docker(value: &str) -> bool {
    value.rsplit(['/', '\\']).next() == Some(DOCKER)
}

fn is_doc_attribute(group: &proc_macro2::Group) -> bool {
    group.delimiter() == Delimiter::Bracket
        && matches!(group.stream().into_iter().next(), Some(TokenTree::Ident(name)) if name == "doc")
}

fn is_punct(token: Option<&TokenTree>, wanted: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == wanted)
}

fn is_ident(token: Option<&TokenTree>, wanted: &str) -> bool {
    matches!(token, Some(TokenTree::Ident(name)) if name == wanted)
}

fn is_parenthesised(token: Option<&TokenTree>) -> bool {
    matches!(token, Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis)
}

/// Each spelling in `stream`, with its line, outside documentation.
fn spellings(stream: TokenStream) -> Vec<(Spelling, usize)> {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    tokens
        .iter()
        .enumerate()
        .flat_map(|(index, token)| {
            let next = |offset: usize| tokens.get(index + offset);
            match token {
                TokenTree::Group(group)
                    if is_doc_attribute(group)
                        && index > 0
                        && is_punct(tokens.get(index - 1), '#') =>
                {
                    Vec::new()
                }
                TokenTree::Group(group) => spellings(group.stream()),
                TokenTree::Literal(literal) => {
                    let line = literal.span().start().line;
                    string_value(literal).map_or_else(Vec::new, |value| {
                        [
                            names_docker(&value).then_some((Spelling::Docker, line)),
                            value
                                .contains(FIXTURE_STATE)
                                .then_some((Spelling::FixtureState, line)),
                        ]
                        .into_iter()
                        .flatten()
                        .collect()
                    })
                }
                TokenTree::Ident(name) if name == "provisioner" && is_parenthesised(next(1)) => {
                    vec![(Spelling::ProvisionerCall, name.span().start().line)]
                }
                TokenTree::Ident(name)
                    if name == "PostgresEndpoint"
                        && is_punct(next(1), ':')
                        && is_punct(next(2), ':')
                        && is_ident(next(3), "new") =>
                {
                    vec![(Spelling::EndpointConstruction, name.span().start().line)]
                }
                _ => Vec::new(),
            }
        })
        .collect()
}

/// The finding `spelling` at `line` of `file` makes, if the file may not
/// spell it.
fn breach(file: &Path, spelling: Spelling, line: usize) -> Option<Finding> {
    let file = file.to_path_buf();
    let runs_corpus = CORPUS_CRATES.iter().any(|krate| file.starts_with(krate));
    match spelling {
        Spelling::Docker => Some(Finding::Docker { file, line }),
        Spelling::FixtureState => Some(Finding::FixtureState { file, line }),
        Spelling::ProvisionerCall => (runs_corpus && file != Path::new(CONFORMANCE_BINARY))
            .then_some(Finding::Provisioner { file, line }),
        Spelling::EndpointConstruction => {
            let is_bound = runs_corpus || file.starts_with("tests");
            (is_bound && file != Path::new(GUIDE_PROGRAMS))
                .then_some(Finding::Endpoint { file, line })
        }
    }
}

/// Every finding over `sources`, Rust files keyed by their paths relative to
/// the workspace root.
pub(crate) fn check(sources: &BTreeMap<PathBuf, String>) -> Vec<Finding> {
    let (fixture, scanned): (Vec<_>, Vec<_>) = sources
        .iter()
        .map(|(file, text)| {
            let found = text
                .parse::<TokenStream>()
                .map(spellings)
                .map_err(|error| error.to_string());
            (file, found)
        })
        .partition(|(file, _)| file.starts_with(FIXTURE));
    let unlexable = fixture.iter().chain(&scanned).filter_map(|(file, found)| {
        found.as_ref().err().map(|reason| Finding::Unlexable {
            file: (*file).clone(),
            reason: reason.clone(),
        })
    });
    let breaches = scanned.iter().flat_map(|(file, found)| {
        found
            .iter()
            .flatten()
            .filter_map(|&(spelling, line)| breach(file, spelling, line))
    });
    let anchored: Vec<Spelling> = fixture
        .iter()
        .flat_map(|(_, found)| found.iter().flatten().map(|&(spelling, _)| spelling))
        .collect();
    let missing = ANCHORS
        .iter()
        .filter(|(spelling, _)| !anchored.contains(spelling))
        .map(|(_, anchor)| Finding::MissingAnchor { anchor });
    unlexable.chain(breaches).chain(missing).collect()
}

/// Checks the workspace enclosing the current directory.
///
/// # Errors
///
/// When the workspace or one of its sources cannot be read.
pub fn run() -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    let root = workspace.root();
    let sources = SCANNED
        .iter()
        .map(|directory| rust_sources(root, Path::new(directory)))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect();
    Ok(crate::verdict(
        "Only the fixture crate reaches the test server.",
        "Database access escapes the fixture crate:",
        &check(&sources),
    ))
}

#[cfg(test)]
mod tests;
