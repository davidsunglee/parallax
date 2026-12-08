//! The fields of a compatibility case file the adapter reads.

use std::error::Error;
use std::fmt;
use std::fs;
use std::path::Path;

use parallax_yaml_json::{JsonValue, Mapping};

/// The corpus directory, relative to the repository root, beneath which every
/// case the adapter answers sits: the only paths an envelope can echo
/// (`m-conformance-adapter`).
const CORPUS: &str = "core/compatibility/cases";

/// A case file, decoded.
#[derive(Debug)]
pub(crate) struct Case {
    /// The path the envelope echoes: the case's path relative to the
    /// repository root, beneath the corpus directory.
    pub(crate) reference: String,
    pub(crate) shape: String,
    pub(crate) tags: Vec<String>,
    when: Mapping,
}

/// A case file the adapter cannot read.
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
    pub(crate) fn read(root: &Path, path: &Path) -> Result<Self, CaseError> {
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
            when,
        })
    }

    /// The tags that name a module.
    pub(crate) fn module_tags(&self) -> impl Iterator<Item = &str> {
        self.tags
            .iter()
            .map(String::as_str)
            .filter(|tag| names_a_module(tag))
    }

    /// The single input a `rejected` case presents, by its `when` key.
    pub(crate) fn rejected_input(&self) -> Option<(&str, &JsonValue)> {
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
