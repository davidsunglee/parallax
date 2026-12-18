//! The compatibility corpus adapter (`core/spec/m-conformance-adapter.md`).
//! No production crate depends on it.
//!
//! [`Adapter`] answers the contract's commands in-process, and the
//! `parallax-conformance` binary is [`command_line`] over it.

mod case;
mod claim;
mod cli;
mod corpus;
mod envelope;
mod lanes;
mod wire;

use std::fs;
use std::path::{Path, PathBuf};

use parallax::DomainModel;
use parallax_core::Binding;
use parallax_descriptor::__private::Undiagnosed;
use parallax_fixture_db::{PINNED_POSTGRES, Provisioner, TestServer};
use parallax_postgres::PostgresBinding;
use parallax_yaml_json::JsonValue;

pub use case::CaseError;
pub use claim::ClaimError;
pub use cli::{Answer, command_line};
pub use envelope::Envelope;

use case::Case;
use claim::Claim;
use envelope::{Command, Diagnostic, Echo};

/// Why the adapter answers no case on the `api-conformance` lane.
const API_LANE: &str =
    "the case is on the api-conformance lane, which Rust's API Conformance Suite grades";

/// Why the adapter's `run` answers no case whose trigger is a
/// `when.concurrency` choreography.
const ROUNDS_LANE: &str = "the case's when.concurrency choreography needs two \
     barrier-synchronized sessions, so the two-session rounds lane grades it through \
     Adapter::replay";

/// The case tag of a case whose run needs a connection holding ordered write
/// transport (`m-case-format`).
const ORDERED_WRITE_TRANSPORT: &str = "ordered-write-transport";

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

/// The binding page whose manifest narrows the claim, beneath the root.
const BINDING_PAGE: &str = "languages/rust/spec/rust.md";

/// The slice catalog the manifest narrows, beneath the root.
const SLICE_CATALOG: &str = "core/spec/slices.md";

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
        let binding = fs::read_to_string(root.join(BINDING_PAGE))
            .map_err(|error| ClaimError::unreadable(BINDING_PAGE, &error))?;
        Self::candidate(root, &binding)
    }

    /// The adapter whose claim the binding page `binding`, a candidate for
    /// `languages/rust/spec/rust.md`, derives from `core/spec/slices.md`
    /// beneath `root`: a claim graded before the page states it.
    ///
    /// # Errors
    ///
    /// [`ClaimError`] when the slice catalog is unreadable or the pages
    /// yield no claim.
    pub fn candidate(root: impl AsRef<Path>, binding: &str) -> Result<Self, ClaimError> {
        let root = root.as_ref();
        let slices = fs::read_to_string(root.join(SLICE_CATALOG))
            .map_err(|error| ClaimError::unreadable(SLICE_CATALOG, &error))?;
        let claim = Claim::effective(&slices, binding)?;
        Ok(Self {
            root: root
                .canonicalize()
                .map_err(|error| ClaimError::unreadable(&root.display().to_string(), &error))?,
            // The adapter opens no run connection, so none holds ordered
            // write transport (`m-conformance-adapter`).
            claim: claim.excluding([ORDERED_WRITE_TRANSPORT.to_owned()]),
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
    /// other by its declared compile eligibility.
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
            None if case.on_api_lane() => Envelope::failed(
                Command::Compile,
                Diagnostic::new("compile-failed", API_LANE),
            ),
            None => match case.run_only() {
                Some(reason) => Envelope::run_only(
                    Echo::new(&case, dialect),
                    Diagnostic::new(
                        "compile-run-only",
                        format!("the corpus declares the case run-only: {reason}"),
                    ),
                ),
                None => match lanes::compile(&self.root, &case) {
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
    /// with no emission or database call: a model by [`rejected_model`] or,
    /// where formation accepts it, by resolving its binding, a binding by
    /// reading and resolving it, a write by the shipped API over a stand-in, and a
    /// query by the shipped API over a port that fails every statement.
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
        let dialect = profile.dialect();
        if let Some(diagnostic) = self.unclaimed(Command::Run, dialect, &case) {
            return Ok(Envelope::unsupported(Command::Run, diagnostic));
        }
        let failed = |message: String| {
            Envelope::failed(Command::Run, Diagnostic::new("run-failed", message))
        };
        let rejected = |field| Envelope::rejected(Echo::new(&case, dialect), profile.name, field);
        let refused_by = |rule| rejected(envelope::rule_field(rule));
        Ok(match (case.shape.as_str(), case.rejected_input()) {
            _ if case.on_api_lane() => failed(API_LANE.to_owned()),
            _ if case.choreographed() => failed(ROUNDS_LANE.to_owned()),
            ("rejected", Some(("model", model))) => {
                diagnosed(model, || self.placement_refusal(&case, model))
                    .map_or_else(failed, rejected)
            }
            ("rejected", Some(("write", write))) => {
                match lanes::rejected_write(&self.root, &case, write) {
                    Ok(rule) => refused_by(rule),
                    Err(failure) => failed(format!("no rule refuses the write: {failure}")),
                }
            }
            ("rejected", Some(("objectQuery", document))) => {
                match lanes::rejected_query(&self.root, &case, document) {
                    Ok(rule) => refused_by(rule),
                    Err(failure) => failed(format!("no rule refuses the query: {failure}")),
                }
            }
            ("rejected", Some(("binding", document))) => match self.binding_rule(&case, document) {
                Ok(rule) => refused_by(rule),
                Err(message) => failed(message),
            },
            ("rejected", input) => failed(format!(
                "Rust answers no rejected case presenting {}",
                input.map_or("no single input", |(kind, _)| kind)
            )),
            _ => match &self.provisioner {
                None => failed("the adapter was given no provisioner".to_owned()),
                Some(provisioner) => match lanes::run(&self.root, &case, provisioner) {
                    Ok(ran) => Envelope::ran(Echo::new(&case, dialect), profile.name, ran),
                    Err(failure) => failed(failure.to_string()),
                },
            },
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
            (Some(provisioner), true) => match lanes::replay(&self.root, &read, provisioner) {
                Ok(ran) => Envelope::ran(Echo::new(&read, declared.dialect()), declared.name, ran),
                Err(failure) => Envelope::failed(
                    Command::Run,
                    Diagnostic::new("run-failed", failure.to_string()),
                ),
            },
        })
    }

    /// The one issue resolving the case's binding, or the corpus default,
    /// against the inline model `model`, which formation accepts, reports,
    /// as an application meets it before any statement.
    fn placement_refusal(
        &self,
        case: &Case,
        model: &JsonValue,
    ) -> Result<(&'static str, JsonValue), String> {
        let model = parallax_descriptor::from_json(
            &parallax_yaml_json::to_json(model).map_err(|error| error.to_string())?,
        )
        .map_err(|error| format!("the accepted model does not load: {error}"))?;
        let document = match case.binding() {
            Some(document) => document.clone(),
            None => corpus::default_binding(&self.root)?,
        };
        let binding = corpus::binding(&document)?;
        resolution_rule(binding, &model)
            .map(envelope::rule_field)
            .map_err(|reason| format!("no rule refuses the model: {reason}"))
    }

    /// The rule that refuses the binding `document` presents for the case's
    /// model: a key the closed binding format does not define, or the code
    /// of the one issue resolving it reports.
    fn binding_rule(&self, case: &Case, document: &JsonValue) -> Result<&'static str, String> {
        let JsonValue::Mapping(documents) = document else {
            return Err("the rejected binding is not keyed by dialect".to_owned());
        };
        let document = documents
            .get("postgres")
            .ok_or_else(|| "the rejected binding names no postgres document".to_owned())?;
        let model = corpus::model(
            &self.root,
            case.model()
                .ok_or_else(|| "the case names no model".to_owned())?,
        )?;
        match corpus::binding(document) {
            Ok(binding) => resolution_rule(binding, &model),
            Err(corpus::Unread::FieldUnknown(_)) => Ok(corpus::BINDING_FIELD_UNKNOWN),
            Err(corpus::Unread::Untranslated(reason)) => Err(reason),
        }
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

/// The refusal field for an inline model, as observed by `run` even when
/// grading formation ahead of the adapter's claim.
///
/// # Errors
///
/// Formation accepted the model, ingestion failed outside the admitted
/// shapes, or an issue location has no representation in the case format.
pub fn rejected_model(model: &JsonValue) -> Result<(&'static str, JsonValue), String> {
    diagnosed(model, || {
        Err(format!(
            "no rule refuses the model: {}",
            Undiagnosed::Accepted
        ))
    })
}

/// The observation field of the diagnosis refusing the descriptor
/// `model`, and `accepted`'s answer where formation accepts it.
fn diagnosed(
    model: &JsonValue,
    accepted: impl FnOnce() -> Result<(&'static str, JsonValue), String>,
) -> Result<(&'static str, JsonValue), String> {
    match rejected_rule(model) {
        Ok(rule) => Ok(envelope::rule_field(rule)),
        Err(Undiagnosed::Several(issues)) => envelope::issues_field(&issues),
        Err(Undiagnosed::Accepted) => accepted(),
        Err(reason) => Err(format!("no rule refuses the model: {reason}")),
    }
}

/// The code of the one issue resolving `binding` against `model` reports.
fn resolution_rule(binding: PostgresBinding, model: &DomainModel) -> Result<&'static str, String> {
    match parallax_core::resolve(&Binding::from(binding), model) {
        Ok(_) => Err("the binding places the whole model".to_owned()),
        Err(refusal) => match refusal.issues() {
            [issue] => Ok(issue.code()),
            issues => Err(format!(
                "the binding is refused with {} issues",
                issues.len()
            )),
        },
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
