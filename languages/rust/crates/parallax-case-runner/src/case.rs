//! A compatibility case file and the fields a run reads of it.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parallax::{DomainModel, TypedModel};
use parallax_descriptor::check_drift;
use parallax_yaml_json::{JsonValue, Mapping};

use crate::corpus::{self, Unassembled};
use crate::json::{member, on_postgres, sequence, stated_index};

/// The corpus directory, relative to the repository root, beneath which every
/// case sits: the only paths an adapter's envelope can echo
/// (`m-conformance-adapter`).
pub(crate) const CORPUS: &str = "core/compatibility/cases";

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
    /// The canonical root of the case's checkout.
    root: PathBuf,
    model: OnceLock<DomainModel>,
    fixtures: OnceLock<Mapping>,
    mirror: Option<TypedModel>,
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
        Self::decode(root, reference, &text).map_err(unreadable)
    }

    /// The one case `id` identifies, as `m-navigate-003` does, in the checkout
    /// whose canonical root is `root`.
    ///
    /// # Errors
    ///
    /// The corpus is unreadable or holds no such case or several, or the case
    /// is one [`read`](Self::read) refuses.
    pub fn identified(root: &Path, id: &str) -> Result<Self, CaseError> {
        let unidentified = |reason: String| CaseError {
            message: format!("cannot find case {id}: {reason}"),
        };
        let named = corpus::files(&root.join(CORPUS))
            .map_err(|error| unidentified(error.to_string()))?
            .into_iter()
            .filter(|path| identity(path) == Some(id))
            .collect::<Vec<_>>();
        match &named[..] {
            [path] => Self::read(root, path),
            paths => Err(unidentified(format!("{} files name it", paths.len()))),
        }
    }

    /// Every case of the checkout whose canonical root is `root`, by path.
    ///
    /// # Errors
    ///
    /// The corpus is unreadable, or holds a case [`read`](Self::read) refuses.
    pub fn all(root: &Path) -> Result<Vec<Self>, CaseError> {
        let mut paths = corpus::files(&root.join(CORPUS)).map_err(|error| CaseError {
            message: format!("cannot read {CORPUS}: {error}"),
        })?;
        paths.sort();
        paths.iter().map(|path| Self::read(root, path)).collect()
    }

    /// The case's ID, as `m-navigate-003`, where its file is named by one.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        identity(Path::new(&self.reference))
    }

    /// The case, whose database serves `mirror` in place of the model the
    /// corpus describes, so that Typed calls reach the structs it composes.
    ///
    /// # Errors
    ///
    /// The mirror is not the model the case names, or that model cannot be
    /// read.
    pub fn mirrored_by(self, mirror: TypedModel) -> Result<Self, Unassembled> {
        check_drift(mirror.domain_model(), self.model()?).map_err(|error| {
            let path = self.model_path().unwrap_or_default();
            format!("the structs do not mirror {path}: {error}")
        })?;
        Ok(Self {
            mirror: Some(mirror),
            ..self
        })
    }

    /// The case `text` spells, whose path beneath `root` is `reference`.
    pub(crate) fn decode(root: &Path, reference: String, text: &str) -> Result<Self, String> {
        let JsonValue::Mapping(case) =
            parallax_yaml_json::parse_yaml(text).map_err(|error| error.to_string())?
        else {
            return Err("it is not a mapping".to_owned());
        };
        let shape = match case.get("shape") {
            Some(JsonValue::String(shape)) => shape.clone(),
            _ => return Err("its shape is not a string".to_owned()),
        };
        let tags = match case.get("tags") {
            None => Vec::new(),
            Some(JsonValue::Sequence(tags)) => tags
                .iter()
                .map(|tag| match tag {
                    JsonValue::String(tag) => Ok(tag.clone()),
                    _ => Err("a tag is not a string".to_owned()),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("its tags are not a list".to_owned()),
        };
        let when = match case.get("when") {
            None => Mapping::default(),
            Some(JsonValue::Mapping(when)) => when.clone(),
            Some(_) => return Err("its `when` is not a mapping".to_owned()),
        };
        Ok(Self {
            reference,
            shape,
            tags,
            document: case,
            when,
            root: root.to_path_buf(),
            model: OnceLock::new(),
            fixtures: OnceLock::new(),
            mirror: None,
        })
    }

    /// The tags that name a module.
    pub(crate) fn module_tags(&self) -> impl Iterator<Item = &str> {
        self.tags
            .iter()
            .map(String::as_str)
            .filter(|tag| names_a_module(tag))
    }

    /// The dialects the case names, as [`named_dialects`] reads them.
    pub(crate) fn dialects(&self) -> BTreeSet<String> {
        named_dialects(&self.document)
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

    /// The Database Calls the case, of a shape that reaches a database, costs on
    /// Postgres: one where it states no count.
    ///
    /// # Errors
    ///
    /// The case states a count that is none on Postgres, which is no omission.
    pub(crate) fn database_calls(&self) -> Result<usize, String> {
        let Some(stated) = self.then().get("databaseCalls") else {
            return Ok(1);
        };
        stated_index(on_postgres(stated))
            .ok_or_else(|| format!("databaseCalls states no count on postgres: {stated:?}"))
    }

    /// The model path the case names, relative to the compatibility
    /// directory.
    pub(crate) fn model_path(&self) -> Option<&str> {
        match self.document.get("model") {
            Some(JsonValue::String(model)) => Some(model),
            _ => None,
        }
    }

    /// The model the case names, whose descriptor the first call reads and
    /// every later one shares.
    ///
    /// # Errors
    ///
    /// The case names no model, or its descriptor is unreadable or forms none.
    pub(crate) fn model(&self) -> Result<&DomainModel, Unassembled> {
        if let Some(model) = self.model.get() {
            return Ok(model);
        }
        let path = self
            .model_path()
            .ok_or_else(|| "the case names no model".to_owned())?;
        let model = corpus::model(&self.root, path)?;
        Ok(self.model.get_or_init(|| model))
    }

    /// The model the case names, where [`model`](Self::model) has read it.
    pub(crate) fn held_model(&self) -> Option<&DomainModel> {
        self.model.get()
    }

    /// The path of the model the case's store is laid out by, whose fixtures it
    /// may start from: the one `given.provisioningModel` names, else the model
    /// the case names (`m-case-format` *Provisioning through another model*).
    pub(crate) fn setup_model_path(&self) -> Result<&str, Unassembled> {
        match self.given().get("provisioningModel") {
            None => Ok(self.model_path().unwrap_or_default()),
            Some(JsonValue::String(path)) => Ok(path),
            Some(_) => Err("given.provisioningModel is not a path".to_owned()),
        }
    }

    /// The fixture rows of the model the case's store is laid out by, by
    /// entity, which the first call reads and every later one shares.
    pub(crate) fn fixtures(&self) -> Result<&Mapping, Unassembled> {
        if let Some(fixtures) = self.fixtures.get() {
            return Ok(fixtures);
        }
        let fixtures = corpus::fixtures(&self.root, self.setup_model_path()?)?;
        Ok(self.fixtures.get_or_init(|| fixtures))
    }

    /// The model [`mirrored_by`](Self::mirrored_by) had the case serve.
    pub(crate) fn mirror(&self) -> Option<&TypedModel> {
        self.mirror.as_ref()
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The Postgres binding document the case places its model with, where
    /// it names one.
    pub(crate) fn binding(&self) -> Option<&JsonValue> {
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
    pub(crate) fn rejected_input(&self) -> Option<(&str, &JsonValue)> {
        let mut inputs = self.when.iter();
        inputs.next().filter(|_| inputs.next().is_none())
    }
}

/// The dialects `case`, a case's document, states an observation under: the keys
/// of its statements' SQL, of its outcome and of the binding it refuses. One that
/// names none applies under every dialect. The binding a case is placed by names
/// none, since a dialect it leaves out takes the corpus default
/// (`m-case-format`).
#[must_use]
pub fn named_dialects(case: &Mapping) -> BTreeSet<String> {
    let listed = |owner, name| sequence(member(owner, name));
    let when = case.get("when");
    let (then, given) = (case.get("then"), case.get("given"));
    let steps = when.into_iter().flat_map(|when| listed(when, "scenario"));
    let attempts = when.into_iter().flat_map(|when| listed(when, "attempts"));
    let rounds = when.and_then(|when| member(when, "concurrency"));
    let rounds = rounds.into_iter().flat_map(|when| listed(when, "rounds"));
    let turns = rounds.flat_map(|round| ["A", "B"].map(|node| member(round, node)));
    let statements = then
        .into_iter()
        .chain(steps.clone())
        .chain(attempts)
        .chain(turns.flatten())
        .flat_map(|owner| listed(owner, "statements"))
        .chain(steps.flat_map(|step| listed(step, "flush")))
        .chain(given.into_iter().flat_map(|given| listed(given, "apply")));
    statements
        .filter_map(|entry| member(entry, "sql"))
        .chain(then.and_then(|then| member(then, "outcome")))
        .chain(when.and_then(|when| member(when, "binding")))
        .flat_map(|keyed| match keyed {
            JsonValue::Mapping(dialects) => dialects.iter().map(|(name, _)| name).collect(),
            _ => Vec::new(),
        })
        .map(str::to_owned)
        .collect()
}

/// An authored statement entry: its Postgres text, and its literal binds,
/// which it writes once for every dialect or keyed by dialect.
#[derive(Debug, Clone)]
pub(crate) struct Authored {
    pub(crate) sql: String,
    pub(crate) binds: Vec<JsonValue>,
}

impl Authored {
    pub(crate) fn read(entry: &JsonValue) -> Result<Self, Unassembled> {
        let JsonValue::Mapping(entry) = entry else {
            return Err("a statement entry is not a mapping".to_owned());
        };
        let sql = match entry.get("sql") {
            Some(JsonValue::Mapping(sql)) => match sql.get("postgres") {
                Some(JsonValue::String(sql)) => sql.clone(),
                _ => return Err("a statement entry has no postgres text".to_owned()),
            },
            _ => return Err("a statement entry's sql is not dialect-keyed".to_owned()),
        };
        let binds = match entry.get("binds") {
            None => Vec::new(),
            Some(JsonValue::Sequence(binds)) => binds.clone(),
            Some(JsonValue::Mapping(dialects)) => match dialects.get("postgres") {
                Some(JsonValue::Sequence(binds)) => binds.clone(),
                _ => return Err("a statement entry has no postgres binds".to_owned()),
            },
            Some(_) => return Err("a statement entry's binds are not a list".to_owned()),
        };
        Ok(Self { sql, binds })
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

/// The case ID the file at `path` is named by: the `<module>-NNN` before its
/// slug (`m-case-format`).
fn identity(path: &Path) -> Option<&str> {
    let stem = path.file_stem()?.to_str()?;
    stem.match_indices('-')
        .map(|(end, _)| &stem[..end])
        .find(|prefix| {
            prefix.rsplit_once('-').is_some_and(|(module, sequence)| {
                names_a_module(module)
                    && sequence.len() == 3
                    && sequence.bytes().all(|byte| byte.is_ascii_digit())
            })
        })
}

/// Whether `path` has a suffix a case file may have.
pub(crate) fn is_yaml(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "yaml" || extension == "yml")
}

fn reference(root: &Path, path: &Path) -> Result<String, String> {
    let path = path.canonicalize().map_err(|error| error.to_string())?;
    let relative = path
        .strip_prefix(root.join(CORPUS))
        .map_err(|_| format!("it is not beneath {CORPUS} of {}", root.display()))?;
    if !is_yaml(&path) {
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
