//! The compatibility corpus adapter (`core/spec/m-conformance-adapter.md`).
//! No production crate depends on it.
//!
//! [`Adapter`] answers the contract's commands in-process, and the
//! `parallax-conformance` binary is [`command_line`] over it.

mod case;
mod claim;
mod cli;
mod envelope;

use std::fs;
use std::path::{Path, PathBuf};

use parallax_descriptor::__private::Undiagnosed;
use parallax_yaml_json::JsonValue;

pub use case::CaseError;
pub use claim::ClaimError;
pub use cli::{Answer, command_line};
pub use envelope::Envelope;

use case::Case;
use claim::Claim;
use envelope::{Command, Diagnostic, Echo};

// Link-only imports keep each declared edge until code here uses it.
use parallax as _;
use parallax_postgres as _;

/// The case tag of a case whose run needs a connection holding ordered write
/// transport (`m-case-format`).
const ORDERED_WRITE_TRANSPORT: &str = "ordered-write-transport";

/// A declared database matrix profile: the name a run reports under, and the
/// dialect it executes in.
struct Profile {
    name: &'static str,
    dialect: &'static str,
}

/// The profiles `run` answers under. The binding page records why a profile
/// names its dialect.
const PROFILES: [Profile; 1] = [Profile {
    name: "pg-full",
    dialect: "postgres",
}];

/// The adapter of one repository checkout: the claim it describes, and the
/// root its case paths are echoed from.
#[derive(Debug)]
pub struct Adapter {
    root: PathBuf,
    claim: Claim,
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
        let page = |path: &str| {
            fs::read_to_string(root.join(path))
                .map_err(|error| ClaimError::unreadable(path, &error))
        };
        let claim = Claim::effective(
            &page("core/spec/slices.md")?,
            &page("languages/rust/spec/rust.md")?,
        )?;
        Ok(Self {
            root: root
                .canonicalize()
                .map_err(|error| ClaimError::unreadable(&root.display().to_string(), &error))?,
            // The adapter opens no run connection, so none holds ordered
            // write transport (`m-conformance-adapter`).
            claim: claim.excluding([ORDERED_WRITE_TRANSPORT.to_owned()]),
        })
    }

    /// The `describe` envelope: the claim, under the adapter's identity.
    #[must_use]
    pub fn describe(&self) -> Envelope {
        Envelope::described(self.claim.clone())
    }

    /// The `compile` envelope of the case at `case` in `dialect`. A claimed
    /// rejected case is run-only by its shape.
    ///
    /// # Errors
    ///
    /// [`CaseError`] when the case file is unreadable, outside the corpus, or
    /// not a `.yaml` or `.yml` file.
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
            None => Envelope::failed(
                Command::Compile,
                Diagnostic::new(
                    "compile-failed",
                    format!("Rust compiles no {} case", case.shape),
                ),
            ),
        })
    }

    /// The `run` envelope of the case at `case` under the profile named
    /// `profile`. A claimed rejected model is answered by
    /// [`rejected_rule`], with no emission and no database call.
    ///
    /// # Errors
    ///
    /// [`CaseError`] when the case file is unreadable, outside the corpus, or
    /// not a `.yaml` or `.yml` file.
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
        if let Some(diagnostic) = self.unclaimed(Command::Run, profile.dialect, &case) {
            return Ok(Envelope::unsupported(Command::Run, diagnostic));
        }
        let failed = |message: String| {
            Envelope::failed(Command::Run, Diagnostic::new("run-failed", message))
        };
        Ok(match (case.shape.as_str(), case.rejected_input()) {
            ("rejected", Some(("model", model))) => match rejected_rule(model) {
                Ok(rule) => {
                    Envelope::rejected(Echo::new(&case, profile.dialect), profile.name, rule)
                }
                Err(undiagnosed) => {
                    failed(format!("no single rule refuses the model: {undiagnosed}"))
                }
            },
            ("rejected", input) => failed(format!(
                "Rust answers no rejected case presenting {}",
                input.map_or("no single input", |(kind, _)| kind)
            )),
            (shape, _) => failed(format!("Rust runs no {shape} case")),
        })
    }

    /// The first claim filter the case command fails, in the contract's
    /// order: command, dialect, shape, module tags, included and excluded
    /// tags.
    fn unclaimed(&self, command: Command, dialect: &str, case: &Case) -> Option<Diagnostic> {
        let claim = &self.claim;
        let unclaimed_modules: Vec<&str> = case
            .module_tags()
            .filter(|tag| !claim.modules.iter().any(|module| module == tag))
            .collect();
        let excluded: Vec<&String> = case
            .tags
            .iter()
            .filter(|tag| claim.exclude.contains(tag))
            .collect();
        if !claim
            .commands
            .iter()
            .any(|claimed| claimed == command.name())
        {
            Some(Diagnostic::new(
                "unsupported-command",
                format!("command {:?} is not claimed", command.name()),
            ))
        } else if !claim.dialects.iter().any(|claimed| claimed == dialect) {
            Some(Diagnostic::new(
                "unsupported-dialect",
                format!("dialect {dialect:?} is not claimed"),
            ))
        } else if !claim.case_shapes.contains(&case.shape) {
            Some(Diagnostic::new(
                "unsupported-case-shape",
                format!("case shape {:?} is not claimed", case.shape),
            ))
        } else if !unclaimed_modules.is_empty() {
            Some(Diagnostic::new(
                "unsupported-module",
                format!("module tags outside the claim: {unclaimed_modules:?}"),
            ))
        } else if !claim.include.is_empty()
            && !case.tags.iter().any(|tag| claim.include.contains(tag))
        {
            Some(Diagnostic::new(
                "unsupported-case-tag",
                format!("case carries none of {:?}", claim.include),
            ))
        } else if !excluded.is_empty() {
            Some(Diagnostic::new(
                "unsupported-case-tag",
                format!("case carries excluded tags: {excluded:?}"),
            ))
        } else {
            None
        }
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
