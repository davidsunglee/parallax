//! The command line: arguments to one adapter command, and its answer to
//! what the process writes and the status it exits with.

use std::path::Path;

use crate::envelope::{Command, Diagnostic, Envelope};
use crate::{Adapter, CaseError};

/// What one invocation writes to stdout and stderr, and the status it exits
/// with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The one JSON envelope, or nothing for a usage error.
    pub stdout: String,
    /// Human-readable text: the usage, on a usage error.
    pub stderr: String,
    /// The contract's exit status.
    pub exit_code: u8,
}

const USAGE: &str = "\
usage: parallax-conformance describe
       parallax-conformance compile --case <case.yaml> --dialect <dialect>
       parallax-conformance run --case <case.yaml> --profile <profile>
";

/// Answers the command `arguments` name, program name excluded, with the
/// adapter of the checkout at `root`.
///
/// A malformed command line exits 2 with the usage on stderr, and an
/// unreadable case exits 2 with an `error` envelope.
#[must_use]
pub fn command_line(root: &Path, arguments: &[String]) -> Answer {
    let Some(request) = Request::parse(arguments) else {
        return Answer {
            stdout: String::new(),
            stderr: USAGE.to_owned(),
            exit_code: 2,
        };
    };
    let failed = |code, error: &dyn std::error::Error| {
        Envelope::failed(request.command(), Diagnostic::new(code, error.to_string()))
    };
    let (envelope, exit_code) = match Adapter::load(root) {
        Err(error) => (failed("adapter-failed", &error), 1),
        Ok(adapter) => match request.answer(&adapter) {
            Ok(envelope) => {
                let exit_code = envelope.exit_code();
                (envelope, exit_code)
            }
            Err(error) => (failed("unreadable-case", &error), 2),
        },
    };
    Answer {
        stdout: envelope.to_json(),
        stderr: String::new(),
        exit_code,
    }
}

enum Request<'a> {
    Describe,
    Compile { case: &'a str, dialect: &'a str },
    Run { case: &'a str, profile: &'a str },
}

impl<'a> Request<'a> {
    fn parse(arguments: &'a [String]) -> Option<Self> {
        let (command, flags) = arguments.split_first()?;
        let flag = |name: &str| -> Option<&'a str> {
            let values: Vec<&'a str> = flags
                .chunks(2)
                .filter(|pair| pair[0] == name)
                .map(|pair| pair.get(1).map(String::as_str))
                .collect::<Option<_>>()?;
            match values[..] {
                [value] => Some(value),
                _ => None,
            }
        };
        let only = |names: &[&str]| {
            flags.len() == 2 * names.len()
                && flags
                    .chunks(2)
                    .all(|pair| names.contains(&pair[0].as_str()))
        };
        match command.as_str() {
            "describe" if flags.is_empty() => Some(Self::Describe),
            "compile" if only(&["--case", "--dialect"]) => Some(Self::Compile {
                case: flag("--case")?,
                dialect: flag("--dialect")?,
            }),
            "run" if only(&["--case", "--profile"]) => Some(Self::Run {
                case: flag("--case")?,
                profile: flag("--profile")?,
            }),
            _ => None,
        }
    }

    fn command(&self) -> Command {
        match self {
            Self::Describe => Command::Describe,
            Self::Compile { .. } => Command::Compile,
            Self::Run { .. } => Command::Run,
        }
    }

    fn answer(&self, adapter: &Adapter) -> Result<Envelope, CaseError> {
        match self {
            Self::Describe => Ok(adapter.describe()),
            Self::Compile { case, dialect } => adapter.compile(Path::new(case), dialect),
            Self::Run { case, profile } => adapter.run(Path::new(case), profile),
        }
    }
}
