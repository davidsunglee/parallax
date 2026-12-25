//! The command line: arguments to one adapter command, and its answer to
//! what the process writes and the status it exits with.

use std::ffi::OsString;
use std::path::Path;

use parallax_fixture_db::Provisioner;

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
/// adapter of the checkout at `root`, whose live runs make their databases
/// with `provisioner`.
///
/// A malformed command line, a non-UTF-8 argument included, exits 2 with the
/// usage on stderr, and an unreadable case exits 2 with an `error` envelope.
///
/// # Panics
///
/// As [`Adapter::compile`] and [`Adapter::run`] do.
#[must_use]
pub fn command_line(
    root: &Path,
    arguments: &[OsString],
    provisioner: Option<Provisioner>,
) -> Answer {
    let arguments: Option<Vec<&str>> = arguments.iter().map(|argument| argument.to_str()).collect();
    let Some(request) = arguments.as_deref().and_then(Request::parse) else {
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
        Ok(adapter) => match request.answer(
            &provisioner
                .into_iter()
                .fold(adapter, Adapter::with_provisioner),
        ) {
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
    fn parse(arguments: &[&'a str]) -> Option<Self> {
        let (command, flags) = arguments.split_first()?;
        let flags: Vec<(&str, &'a str)> = flags
            .chunks(2)
            .map(|pair| match *pair {
                [name, value] if !value.starts_with("--") => Some((name, value)),
                _ => None,
            })
            .collect::<Option<_>>()?;
        let values = |case_flag: &str, other_flag: &str| match flags[..] {
            [(first, case), (second, other)] | [(second, other), (first, case)]
                if (first, second) == (case_flag, other_flag) =>
            {
                Some((case, other))
            }
            _ => None,
        };
        match *command {
            "describe" if flags.is_empty() => Some(Self::Describe),
            "compile" => {
                values("--case", "--dialect").map(|(case, dialect)| Self::Compile { case, dialect })
            }
            "run" => {
                values("--case", "--profile").map(|(case, profile)| Self::Run { case, profile })
            }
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
