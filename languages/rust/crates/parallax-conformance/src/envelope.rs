//! The JSON documents the adapter answers with
//! (`core/schemas/conformance-adapter.schema.json`).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use parallax_core::{ModelIssue, ModelIssues, ModelLocation};
use parallax_yaml_json::{Integer, JsonValue, Mapping, from_value, parse_json};

use crate::case::Case;
use crate::claim::Claim;
use crate::lanes::{Emission, Ran};

/// A command of the adapter contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Describe,
    Compile,
    Run,
}

impl Command {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Describe => "describe",
            Self::Compile => "compile",
            Self::Run => "run",
        }
    }
}

/// One diagnostic: the filter a case command failed, or why the adapter
/// failed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Diagnostic {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl Diagnostic {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// What a case command echoes of the case it answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Echo {
    case: String,
    dialect: String,
    shape: String,
}

impl Echo {
    pub(crate) fn new(case: &Case, dialect: &str) -> Self {
        Self {
            case: case.reference.clone(),
            dialect: dialect.to_owned(),
            shape: case.shape.clone(),
        }
    }
}

/// The one JSON document a command writes, and the exit status it implies.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    command: Command,
    answer: Answer,
}

#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Described(Claim),
    RunOnly(Echo, Diagnostic),
    Ran {
        echo: Echo,
        profile: &'static str,
        ran: Ran,
    },
    Compiled(Echo, Vec<Emission>),
    Unsupported(Diagnostic),
    Failed(Diagnostic),
}

impl Envelope {
    pub(crate) fn described(claim: Claim) -> Self {
        Self {
            command: Command::Describe,
            answer: Answer::Described(claim),
        }
    }

    pub(crate) fn run_only(echo: Echo, diagnostic: Diagnostic) -> Self {
        Self {
            command: Command::Compile,
            answer: Answer::RunOnly(echo, diagnostic),
        }
    }

    pub(crate) fn rejected(
        echo: Echo,
        profile: &'static str,
        rejection: (&'static str, JsonValue),
    ) -> Self {
        Self::ran(
            echo,
            profile,
            Ran {
                emissions: Vec::new(),
                observations: vec![
                    rejection,
                    ("databaseCalls", JsonValue::Integer(Integer::from(0))),
                ],
            },
        )
    }

    pub(crate) fn compiled(echo: Echo, emissions: Vec<Emission>) -> Self {
        Self {
            command: Command::Compile,
            answer: Answer::Compiled(echo, emissions),
        }
    }

    pub(crate) fn ran(echo: Echo, profile: &'static str, ran: Ran) -> Self {
        Self {
            command: Command::Run,
            answer: Answer::Ran { echo, profile, ran },
        }
    }

    pub(crate) fn unsupported(command: Command, diagnostic: Diagnostic) -> Self {
        Self {
            command,
            answer: Answer::Unsupported(diagnostic),
        }
    }

    pub(crate) fn failed(command: Command, diagnostic: Diagnostic) -> Self {
        Self {
            command,
            answer: Answer::Failed(diagnostic),
        }
    }

    /// The exit status the contract pairs with the envelope's status: 0 for
    /// `ok`, 10 for `unsupported`, 11 for `run-only` and 1 for `error`.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match self.answer {
            Answer::Described(_) | Answer::Ran { .. } | Answer::Compiled(..) => 0,
            Answer::Unsupported(_) => 10,
            Answer::RunOnly(..) => 11,
            Answer::Failed(_) => 1,
        }
    }

    /// The envelope as one JSON document.
    #[must_use]
    #[expect(
        clippy::expect_used,
        clippy::missing_panics_doc,
        reason = "an envelope holds no infinite or NaN float, the values JSON cannot write"
    )]
    pub fn to_json(&self) -> String {
        parallax_yaml_json::to_json(&self.json_value()).expect("an envelope is writable as JSON")
    }

    fn json_value(&self) -> JsonValue {
        let status = match self.answer {
            Answer::Described(_) | Answer::Ran { .. } | Answer::Compiled(..) => "ok",
            Answer::Unsupported(_) => "unsupported",
            Answer::RunOnly(..) => "run-only",
            Answer::Failed(_) => "error",
        };
        let common = [
            ("schemaVersion", string("1")),
            ("command", string(self.command.name())),
            ("status", string(status)),
            (
                "adapter",
                object([
                    ("language", string("rust")),
                    ("name", string(env!("CARGO_PKG_NAME"))),
                    ("version", string(env!("CARGO_PKG_VERSION"))),
                ]),
            ),
        ];
        let specific = match &self.answer {
            Answer::Described(claim) => vec![("capabilities", capabilities(claim))],
            Answer::RunOnly(echo, diagnostic) => [
                echoed(echo, None),
                vec![("diagnostics", diagnostics(diagnostic))],
            ]
            .concat(),
            Answer::Compiled(echo, compiled) => [
                echoed(echo, None),
                vec![
                    ("emissions", emissions(compiled)),
                    (
                        "databaseCalls",
                        JsonValue::Integer(Integer::from(
                            i64::try_from(compiled.len()).unwrap_or(i64::MAX),
                        )),
                    ),
                ],
            ]
            .concat(),
            Answer::Ran { echo, profile, ran } => [
                echoed(echo, Some(profile)),
                vec![
                    ("emissions", emissions(&ran.emissions)),
                    (
                        "observations",
                        object(
                            ran.observations
                                .iter()
                                .map(|(key, value)| (*key, value.clone())),
                        ),
                    ),
                ],
            ]
            .concat(),
            Answer::Unsupported(diagnostic) | Answer::Failed(diagnostic) => {
                vec![("diagnostics", diagnostics(diagnostic))]
            }
        };
        object(common.into_iter().chain(specific))
    }
}

pub(crate) fn rule_field(rule: &str) -> (&'static str, JsonValue) {
    ("rejectedRule", string(rule))
}

static CASE_SCHEMA: LazyLock<Result<JsonValue, String>> = LazyLock::new(|| {
    parse_json(include_str!(
        "../../../../../core/schemas/compatibility-case.schema.json"
    ))
    .map_err(|error| error.to_string())
});

/// Every code a case names a raised error by: the values the case schema
/// admits for a `rejectedRule` or an `expectError`.
static RAISED_CODES: LazyLock<Result<BTreeSet<String>, String>> = LazyLock::new(|| {
    let schema = CASE_SCHEMA.as_ref().map_err(Clone::clone)?;
    Ok(raised_codes(schema, member(schema, "$defs")))
});

fn member<'v>(value: &'v JsonValue, key: &str) -> Option<&'v JsonValue> {
    match value {
        JsonValue::Mapping(fields) => fields.get(key),
        _ => None,
    }
}

fn raised_codes(node: &JsonValue, definitions: Option<&JsonValue>) -> BTreeSet<String> {
    match node {
        JsonValue::Mapping(fields) => fields
            .iter()
            .flat_map(|(key, value)| {
                let raised = matches!(key, "rejectedRule" | "expectError");
                let mut codes = raised_codes(value, definitions);
                codes.extend(
                    raised
                        .then(|| admitted(value, definitions))
                        .into_iter()
                        .flatten(),
                );
                codes
            })
            .collect(),
        JsonValue::Sequence(items) => items
            .iter()
            .flat_map(|item| raised_codes(item, definitions))
            .collect(),
        _ => BTreeSet::new(),
    }
}

/// The strings the schema `node` admits, itself or through the definition it
/// refers to.
fn admitted(node: &JsonValue, definitions: Option<&JsonValue>) -> Vec<String> {
    let referred = match member(node, "$ref") {
        Some(JsonValue::String(reference)) => reference
            .strip_prefix("#/$defs/")
            .and_then(|name| member(definitions?, name)),
        _ => None,
    };
    let node = referred.unwrap_or(node);
    let values = match member(node, "enum") {
        Some(JsonValue::Sequence(values)) => values.iter().collect(),
        _ => member(node, "const").into_iter().collect::<Vec<_>>(),
    };
    values
        .into_iter()
        .filter_map(|value| match value {
            JsonValue::String(code) => Some(code.clone()),
            _ => None,
        })
        .collect()
}

/// Whether core authors `code` to name a raised error, which any other code
/// names in this binding alone.
pub(crate) fn names_a_raised_error(code: &str) -> Result<bool, String> {
    let codes = RAISED_CODES.as_ref().map_err(Clone::clone)?;
    Ok(codes.contains(code))
}

static ISSUE_CODES: LazyLock<Result<Vec<String>, String>> = LazyLock::new(|| {
    let schema = CASE_SCHEMA.as_ref().map_err(Clone::clone)?;
    let codes = [
        "$defs",
        "rejectedIssues",
        "items",
        "properties",
        "code",
        "enum",
    ]
    .into_iter()
    .try_fold(schema, member)
    .ok_or("missing rejectedIssues vocabulary in the case schema")?;
    from_value(codes).map_err(|error| error.to_string())
});

pub(crate) fn issues_field(issues: &ModelIssues) -> Result<(&'static str, JsonValue), String> {
    let codes = ISSUE_CODES.as_ref().map_err(Clone::clone)?;
    if let Some(issue) = issues
        .iter()
        .find(|issue| !codes.iter().any(|code| code == issue.code()))
    {
        return Err(format!(
            "unsupported formation issue code: {}",
            issue.code()
        ));
    }
    let records = issues.iter().map(issue_record).collect::<Result<_, _>>()?;
    Ok(("rejectedIssues", JsonValue::Sequence(records)))
}

fn issue_record(issue: &ModelIssue) -> Result<JsonValue, String> {
    let related = issue
        .related()
        .iter()
        .map(location)
        .collect::<Result<_, _>>()?;
    Ok(object([
        ("code", string(issue.code())),
        ("location", location(issue.location())?),
        ("related", JsonValue::Sequence(related)),
    ]))
}

fn location(location: &ModelLocation) -> Result<JsonValue, String> {
    let kind = match location {
        ModelLocation::Entity(_) => "entity",
        ModelLocation::Attribute(..) => "attribute",
        ModelLocation::Relationship(..) => "relationship",
        _ => return Err(format!("unsupported formation issue location: {location}")),
    };
    Ok(object([(kind, JsonValue::String(location.to_string()))]))
}

/// The echoed case fields; `profile` only for `run`, which executes under one.
fn echoed(echo: &Echo, profile: Option<&str>) -> Vec<(&'static str, JsonValue)> {
    [("case", string(&echo.case))]
        .into_iter()
        .chain(profile.map(|profile| ("profile", string(profile))))
        .chain([
            ("dialect", string(&echo.dialect)),
            ("caseShape", string(&echo.shape)),
        ])
        .collect()
}

fn emissions(emissions: &[Emission]) -> JsonValue {
    JsonValue::Sequence(
        emissions
            .iter()
            .map(|emission| {
                object(
                    [("casePointer", string(&emission.pointer))]
                        .into_iter()
                        .chain(emission.purpose.map(|purpose| ("purpose", string(purpose))))
                        .chain([
                            ("sql", string(&emission.sql)),
                            ("binds", JsonValue::Sequence(emission.binds.clone())),
                        ]),
                )
            })
            .collect(),
    )
}

fn capabilities(claim: &Claim) -> JsonValue {
    let case_tags = [("include", &claim.include), ("exclude", &claim.exclude)]
        .into_iter()
        .filter(|(_, tags)| !tags.is_empty())
        .map(|(key, tags)| (key, strings(tags)))
        .collect::<Vec<_>>();
    object(
        [
            ("modules", strings(&claim.modules)),
            ("dialects", strings(&claim.dialects)),
            ("caseShapes", strings(&claim.case_shapes)),
        ]
        .into_iter()
        .chain((!case_tags.is_empty()).then(|| ("caseTags", object(case_tags))))
        .chain([
            ("commands", strings(&claim.commands)),
            ("provisioning", string(&claim.provisioning)),
        ]),
    )
}

fn diagnostics(diagnostic: &Diagnostic) -> JsonValue {
    JsonValue::Sequence(vec![object([
        ("code", string(diagnostic.code)),
        ("message", string(&diagnostic.message)),
    ])])
}

fn string(text: &str) -> JsonValue {
    JsonValue::String(text.to_owned())
}

fn strings(texts: &[String]) -> JsonValue {
    JsonValue::Sequence(texts.iter().map(|text| string(text)).collect())
}

#[expect(
    clippy::expect_used,
    reason = "every envelope object is written with distinct literal keys"
)]
fn object<'k>(entries: impl IntoIterator<Item = (&'k str, JsonValue)>) -> JsonValue {
    JsonValue::Mapping(
        Mapping::from_entries(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value)),
        )
        .expect("envelope keys are distinct"),
    )
}
