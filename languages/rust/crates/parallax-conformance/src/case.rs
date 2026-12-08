//! The fields of a compatibility case file the adapter reads.

use std::error::Error;
use std::fmt;
use std::fs;
use std::path::Path;

use parallax_yaml_json::{Document, Mapping};

/// A case file, decoded.
#[derive(Debug)]
pub(crate) struct Case {
    /// The path the envelope echoes: relative to the repository root when the
    /// case sits beneath it.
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
        let text = fs::read_to_string(path).map_err(|error| unreadable(error.to_string()))?;
        let Document::Mapping(case) =
            parallax_yaml_json::parse_yaml(&text).map_err(|error| unreadable(error.to_string()))?
        else {
            return Err(unreadable("it is not a mapping".to_owned()));
        };
        let shape = match case.get("shape") {
            Some(Document::String(shape)) => shape.clone(),
            _ => return Err(unreadable("its shape is not a string".to_owned())),
        };
        let tags = match case.get("tags") {
            None => Vec::new(),
            Some(Document::Sequence(tags)) => tags
                .iter()
                .map(|tag| match tag {
                    Document::String(tag) => Ok(tag.clone()),
                    _ => Err(unreadable("a tag is not a string".to_owned())),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(unreadable("its tags are not a list".to_owned())),
        };
        let when = match case.get("when") {
            None => Mapping::default(),
            Some(Document::Mapping(when)) => when.clone(),
            Some(_) => return Err(unreadable("its `when` is not a mapping".to_owned())),
        };
        Ok(Self {
            reference: reference(root, path),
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
            .filter(|tag| tag.starts_with("m-"))
    }

    /// The single input a `rejected` case presents, by its `when` key.
    pub(crate) fn rejected_input(&self) -> Option<(&str, &Document)> {
        match self.when.iter().collect::<Vec<_>>()[..] {
            [(kind, input)] => Some((kind, input)),
            _ => None,
        }
    }
}

fn reference(root: &Path, path: &Path) -> String {
    path.canonicalize()
        .ok()
        .and_then(|path| {
            path.strip_prefix(root).ok().map(|relative| {
                relative
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/")
            })
        })
        .unwrap_or_else(|| path.display().to_string())
}
