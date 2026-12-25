//! A compatibility case file and the fields a run reads of it.

use std::error::Error;
use std::fmt;
use std::fs;
use std::path::Path;

use parallax_yaml_json::{JsonValue, Mapping};

/// The corpus directory, relative to the repository root, beneath which every
/// case sits: the only paths an adapter's envelope can echo
/// (`m-conformance-adapter`).
const CORPUS: &str = "core/compatibility/cases";

/// A case file, decoded.
#[derive(Debug)]
pub struct Case {
    /// The case's path relative to the repository root, beneath the corpus
    /// directory.
    pub reference: String,
    pub shape: String,
    pub tags: Vec<String>,
    document: Mapping,
    when: Mapping,
}

/// Why a case file cannot be read.
#[derive(Debug)]
pub struct CaseError {
    message: String,
}

impl fmt::Display for CaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for CaseError {}

impl Case {
    /// The case in the file at `path`, of the checkout whose canonical root
    /// is `root`.
    ///
    /// # Errors
    ///
    /// The file is unreadable or no case, sits outside the corpus, or is not a
    /// `.yaml` or `.yml` file.
    pub fn read(root: &Path, path: &Path) -> Result<Self, CaseError> {
        let unreadable = |reason: String| CaseError {
            message: format!("cannot read case {}: {reason}", path.display()),
        };
        let reference = reference(root, path).map_err(unreadable)?;
        let text = fs::read_to_string(path).map_err(|error| unreadable(error.to_string()))?;
        let JsonValue::Mapping(case) =
            parallax_yaml_json::parse_yaml(&text).map_err(|error| unreadable(error.to_string()))?
        else {
            return Err(unreadable("it is not a mapping".to_owned()));
        };
        let shape = match case.get("shape") {
            Some(JsonValue::String(shape)) => shape.clone(),
            _ => return Err(unreadable("its shape is not a string".to_owned())),
        };
        let tags = match case.get("tags") {
            None => Vec::new(),
            Some(JsonValue::Sequence(tags)) => tags
                .iter()
                .map(|tag| match tag {
                    JsonValue::String(tag) => Ok(tag.clone()),
                    _ => Err(unreadable("a tag is not a string".to_owned())),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(unreadable("its tags are not a list".to_owned())),
        };
        let when = match case.get("when") {
            None => Mapping::default(),
            Some(JsonValue::Mapping(when)) => when.clone(),
            Some(_) => return Err(unreadable("its `when` is not a mapping".to_owned())),
        };
        Ok(Self {
            reference,
            shape,
            tags,
            document: case,
            when,
        })
    }

    /// The tags that name a module.
    pub fn module_tags(&self) -> impl Iterator<Item = &str> {
        self.tags
            .iter()
            .map(String::as_str)
            .filter(|tag| names_a_module(tag))
    }

    pub(crate) fn when(&self) -> &Mapping {
        &self.when
    }

    pub(crate) fn given(&self) -> &Mapping {
        self.section("given")
    }

    pub(crate) fn then(&self) -> &Mapping {
        self.section("then")
    }

    /// The model path the case names, relative to the compatibility
    /// directory.
    #[must_use]
    pub fn model(&self) -> Option<&str> {
        match self.document.get("model") {
            Some(JsonValue::String(model)) => Some(model),
            _ => None,
        }
    }

    /// The Postgres binding document the case places its model with, where
    /// it names one.
    #[must_use]
    pub fn binding(&self) -> Option<&JsonValue> {
        match self.document.get("binding") {
            Some(JsonValue::Mapping(bindings)) => bindings.get("postgres"),
            _ => None,
        }
    }

    /// Whether the case's trigger is a `when.concurrency` choreography.
    #[must_use]
    pub fn choreographed(&self) -> bool {
        self.when().get("concurrency").is_some()
    }

    /// Whether the harness leaves the case to each language's API
    /// Conformance Suite (`m-case-format` *Case lanes*).
    #[must_use]
    pub fn on_api_lane(&self) -> bool {
        matches!(self.document.get("lane"), Some(JsonValue::String(lane)) if lane == "api-conformance")
    }

    /// Whether the case is graded on the state it states rather than on
    /// goldens (`m-case-format` *State-graded scenarios*).
    pub(crate) fn state_graded(&self) -> bool {
        matches!(self.document.get("grading"), Some(JsonValue::String(grading)) if grading == "state")
    }

    /// Why the corpus declares the case run-only, where it does.
    #[must_use]
    pub fn run_only(&self) -> Option<&str> {
        match self.document.get("compileEligibility") {
            Some(JsonValue::Mapping(eligibility)) => {
                match (eligibility.get("mode"), eligibility.get("reason")) {
                    (Some(JsonValue::String(mode)), reason) if mode == "run-only" => {
                        Some(match reason {
                            Some(JsonValue::String(reason)) => reason.as_str(),
                            _ => "run-only",
                        })
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn section(&self, key: &str) -> &Mapping {
        static EMPTY: std::sync::LazyLock<Mapping> = std::sync::LazyLock::new(Mapping::default);
        match self.document.get(key) {
            Some(JsonValue::Mapping(section)) => section,
            _ => &EMPTY,
        }
    }

    /// The single input a `rejected` case presents, by its `when` key.
    #[must_use]
    pub fn rejected_input(&self) -> Option<(&str, &JsonValue)> {
        match self.when.iter().collect::<Vec<_>>()[..] {
            [(kind, input)] => Some((kind, input)),
            _ => None,
        }
    }
}

/// The reserved module tag grammar `^m-[a-z0-9]+(-[a-z0-9]+)*$`
/// (`m-case-format`); every other tag is a feature tag.
fn names_a_module(tag: &str) -> bool {
    tag.strip_prefix("m-").is_some_and(|slug| {
        slug.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
    })
}

fn reference(root: &Path, path: &Path) -> Result<String, String> {
    let path = path.canonicalize().map_err(|error| error.to_string())?;
    let relative = path
        .strip_prefix(root.join(CORPUS))
        .map_err(|_| format!("it is not beneath {CORPUS} of {}", root.display()))?;
    if !path
        .extension()
        .is_some_and(|extension| extension == "yaml" || extension == "yml")
    {
        return Err("it is not a `.yaml` or `.yml` file".to_owned());
    }
    Ok([CORPUS.into()]
        .into_iter()
        .chain(
            relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy()),
        )
        .collect::<Vec<_>>()
        .join("/"))
}
