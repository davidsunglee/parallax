//! The compatibility corpus adapter (`core/spec/m-conformance-adapter.md`).
//! No production crate depends on it.
//!
//! [`Adapter`] answers the contract's commands in-process, and the
//! `parallax-conformance` binary is [`command_line`] over it.

mod cli;
mod envelope;

use std::path::{Path, PathBuf};

use parallax_case_runner::api_calls::ApiCalls;
use parallax_case_runner::case::Case;
use parallax_case_runner::claim::{Claim, Exclusion};
use parallax_case_runner::perform;
use parallax_descriptor::__private::Undiagnosed;
use parallax_fixture_db::{PINNED_POSTGRES, Provisioner, TestServer};
use parallax_yaml_json::JsonValue;

pub use cli::{Answer, command_line};
pub use envelope::Envelope;
pub use parallax_case_runner::case::CaseError;
pub use parallax_case_runner::claim::ClaimError;
pub use parallax_case_runner::perform::rejected_model;

use envelope::{Command, Diagnostic, Echo};

/// Why the adapter performs no case on the `api-conformance` lane.
const API_LANE: &str =
    "the case is on the api-conformance lane, which Rust's API Conformance Suite grades";

/// Why the adapter's `run` answers no case whose trigger is a
/// `when.concurrency` choreography.
const ROUNDS_LANE: &str = "the case's when.concurrency choreography needs two \
     barrier-synchronized sessions, so the two-session rounds lane grades it through \
     Adapter::replay";

/// A declared database matrix profile (`database-provider-test-contract.md`):
/// the name a run reports under, and the server its runs provision on, whose
/// adapter's dialect is the one it executes in.
struct Profile {
    name: &'static str,
    server: &'static TestServer,
}

impl Profile {
    fn dialect(&self) -> &'static str {
        self.server.dialect().name()
    }
}

/// The profiles `run` answers under.
const PROFILES: [Profile; 1] = [Profile {
    name: "pg-full",
    server: &PINNED_POSTGRES,
}];

/// The adapter of one repository checkout: the claim it describes, and the
/// root its case paths are echoed from.
#[derive(Debug)]
pub struct Adapter {
    root: PathBuf,
    claim: Claim,
    provisioner: Option<Provisioner>,
}

impl Adapter {
    /// The adapter whose claim is the effective claim the binding page
    /// `languages/rust/spec/rust.md` derives from `core/spec/slices.md`,
    /// both read beneath `root`.
    ///
    /// # Errors
    ///
    /// [`ClaimError`] when either page is unreadable or yields no claim.
    pub fn load(root: impl AsRef<Path>) -> Result<Self, ClaimError> {
        let root = root.as_ref();
        let claim = Claim::load(root)?;
        Ok(Self {
            root: root
                .canonicalize()
                .map_err(|error| ClaimError::unreadable(&root.display().to_string(), &error))?,
            claim,
            provisioner: None,
        })
    }

    /// The adapter, making the databases its live runs need with
    /// `provisioner`. Without one, a run that needs a database fails.
    #[must_use]
    pub fn with_provisioner(self, provisioner: Provisioner) -> Self {
        Self {
            provisioner: Some(provisioner),
            ..self
        }
    }

    /// The `describe` envelope: the claim, under the adapter's identity.
    #[must_use]
    pub fn describe(&self) -> Envelope {
        Envelope::described(self.claim.clone())
    }

    /// The `compile` envelope of the case at `case` in `dialect`: the
    /// statements the shipped API presents to a stand-in that executes
    /// nothing. A claimed rejected case is run-only by its shape, and any
    /// other by its declared compile eligibility, whatever its lane. One that
    /// is neither is refused where it is on the `api-conformance` lane.
    ///
    /// # Errors
    ///
    /// [`CaseError`] when the case file is unreadable, outside the corpus, or
    /// not a `.yaml` or `.yml` file.
    ///
    /// # Panics
    ///
    /// Within an asynchronous execution context, for a case it performs, which
    /// blocks on a runtime of its own.
    pub fn compile(&self, case: &Path, dialect: &str) -> Result<Envelope, CaseError> {
        let case = Case::read(&self.root, case)?;
        Ok(match self.unclaimed(Command::Compile, dialect, &case) {
            Some(diagnostic) => Envelope::unsupported(Command::Compile, diagnostic),
            None if case.shape == "rejected" => Envelope::run_only(
                Echo::new(&case, dialect),
                Diagnostic::new(
                    "compile-run-only",
                    "a rejected case carries no golden SQL, so only run grades it",
                ),
            ),
            None => match case.run_only() {
                Some(reason) => Envelope::run_only(
                    Echo::new(&case, dialect),
                    Diagnostic::new(
                        "compile-run-only",
                        format!("the corpus declares the case run-only: {reason}"),
                    ),
                ),
                None if case.on_api_lane() => Envelope::failed(
                    Command::Compile,
                    Diagnostic::new("compile-failed", API_LANE),
                ),
                None => match perform::compile(&case) {
                    Ok(emissions) => Envelope::compiled(Echo::new(&case, dialect), emissions),
                    Err(failure) => Envelope::failed(
                        Command::Compile,
                        Diagnostic::new("compile-failed", failure.to_string()),
                    ),
                },
            },
        })
    }

    /// The `run` envelope of the case at `case` under the profile named
    /// `profile`. A claimed rejected case is answered with its rule or issues,
    /// with no emission or database call and no provisioner, as
    /// [`refuse`](perform::refuse) answers it.
    ///
    /// # Errors
    ///
    /// [`CaseError`] when the case file is unreadable, outside the corpus, or
    /// not a `.yaml` or `.yml` file.
    ///
    /// # Panics
    ///
    /// Within an asynchronous execution context, for a case it performs, which
    /// blocks on a runtime of its own.
    pub fn run(&self, case: &Path, profile: &str) -> Result<Envelope, CaseError> {
        let Some(profile) = PROFILES.iter().find(|declared| declared.name == profile) else {
            return Ok(Envelope::unsupported(
                Command::Run,
                Diagnostic::new(
                    "unsupported-profile",
                    format!("unknown profile {profile:?}"),
                ),
            ));
        };
        let case = Case::read(&self.root, case)?;
        let dialect = profile.dialect();
        if let Some(diagnostic) = self.unclaimed(Command::Run, dialect, &case) {
            return Ok(Envelope::unsupported(Command::Run, diagnostic));
        }
        let failed = |message: String| {
            Envelope::failed(Command::Run, Diagnostic::new("run-failed", message))
        };
        let answered = match &self.provisioner {
            _ if case.on_api_lane() => return Ok(failed(API_LANE.to_owned())),
            _ if case.choreographed() => return Ok(failed(ROUNDS_LANE.to_owned())),
            _ if case.shape == "rejected" => perform::refuse(&case),
            None => return Ok(failed("the adapter was given no provisioner".to_owned())),
            Some(provisioner) => perform::run(&case, &ApiCalls::wire(), provisioner),
        };
        Ok(match answered {
            Ok(observations) => {
                Envelope::ran(Echo::new(&case, dialect), profile.name, observations)
            }
            Err(failure) => failed(failure.to_string()),
        })
    }

    /// The `run` envelope of the case at `case`, whose trigger is a
    /// `when.concurrency` choreography, under the profile named `profile`:
    /// its authored rounds replayed on two sessions of the shipped port,
    /// each one transaction held at the isolation level the case resolves.
    /// It observes each step's outcome by round and node under `rounds` —
    /// its rows, affected-row counts, raised error, and whether a blocking
    /// step was seen waiting — and the tables the case states once both
    /// sessions have ended. A case the claim leaves out, or one with no
    /// choreography, is answered as `run` answers it.
    ///
    /// # Errors
    ///
    /// [`CaseError`] when the case file is unreadable, outside the corpus, or
    /// not a `.yaml` or `.yml` file.
    ///
    /// # Panics
    ///
    /// Within an asynchronous execution context, for a case it performs, which
    /// blocks on a runtime of its own.
    pub fn replay(&self, case: &Path, profile: &str) -> Result<Envelope, CaseError> {
        let Some(declared) = PROFILES.iter().find(|declared| declared.name == profile) else {
            return self.run(case, profile);
        };
        let read = Case::read(&self.root, case)?;
        let claimed = self
            .unclaimed(Command::Run, declared.dialect(), &read)
            .is_none();
        Ok(match (&self.provisioner, claimed && read.choreographed()) {
            (_, false) => return self.run(case, profile),
            (None, true) => Envelope::failed(
                Command::Run,
                Diagnostic::new("run-failed", "the adapter was given no provisioner"),
            ),
            (Some(provisioner), true) => {
                match perform::run(&read, &ApiCalls::wire(), provisioner) {
                    Ok(observations) => Envelope::ran(
                        Echo::new(&read, declared.dialect()),
                        declared.name,
                        observations,
                    ),
                    Err(failure) => Envelope::failed(
                        Command::Run,
                        Diagnostic::new("run-failed", failure.to_string()),
                    ),
                }
            }
        })
    }

    /// The first claim filter the case command fails, in the contract's
    /// order: command, dialect, then what of the case the claim leaves out.
    fn unclaimed(&self, command: Command, dialect: &str, case: &Case) -> Option<Diagnostic> {
        let claim = &self.claim;
        let command = command.name();
        if !claim.commands.iter().any(|claimed| claimed == command) {
            return Some(Diagnostic::new(
                "unsupported-command",
                format!("command {command:?} is not claimed"),
            ));
        }
        if !claim.dialects.iter().any(|claimed| claimed == dialect) {
            return Some(Diagnostic::new(
                "unsupported-dialect",
                format!("dialect {dialect:?} is not claimed"),
            ));
        }
        claim.excludes(case).map(|exclusion| match exclusion {
            Exclusion::Dialects(named) => Diagnostic::new(
                "unsupported-dialect",
                format!("the case states nothing outside the dialects {named:?}"),
            ),
            Exclusion::Shape(shape) => Diagnostic::new(
                "unsupported-case-shape",
                format!("case shape {shape:?} is not claimed"),
            ),
            Exclusion::Modules(modules) => Diagnostic::new(
                "unsupported-module",
                format!("module tags outside the claim: {modules:?}"),
            ),
            Exclusion::Missing(included) => Diagnostic::new(
                "unsupported-case-tag",
                format!("case carries none of {included:?}"),
            ),
            Exclusion::Excluded(excluded) => Diagnostic::new(
                "unsupported-case-tag",
                format!("case carries excluded tags: {excluded:?}"),
            ),
        })
    }
}

/// The rule that refuses the descriptor `model`: the code of the one issue
/// its diagnosis reports, through the production ingestion and formation
/// path.
///
/// # Errors
///
/// [`Undiagnosed`] when formation accepts the model, refuses it with more
/// than one issue, or an ingestion phase refuses it outside the diagnosed
/// family shapes.
pub fn rejected_rule(model: &JsonValue) -> Result<&'static str, Undiagnosed> {
    parallax_descriptor::__private::diagnose(model).map(|issue| issue.code())
}

#[cfg(test)]
mod tests;
