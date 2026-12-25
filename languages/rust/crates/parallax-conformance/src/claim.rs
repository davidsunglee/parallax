//! The effective claim: the canonical claim of the slice the binding names,
//! less what the binding's manifest leaves unclaimed (`core/spec/slices.md`,
//! *Adopting a slice*).

use std::error::Error;
use std::fmt;

use parallax_yaml_json::{JsonValue, Mapping};

/// What a binding claims of the corpus, which selects the cases it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub modules: Vec<String>,
    pub dialects: Vec<String>,
    pub case_shapes: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub commands: Vec<String>,
    pub provisioning: String,
}

/// Why the slice catalog or the binding's manifest yields no claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimError {
    message: String,
}

impl ClaimError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The error of the page at `path`, whose read failed with `error`.
    #[must_use]
    pub fn unreadable(path: &str, error: &std::io::Error) -> Self {
        Self::new(format!("cannot read {path}: {error}"))
    }
}

impl fmt::Display for ClaimError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for ClaimError {}

impl Claim {
    /// The effective claim of the binding whose page is `binding`, against
    /// the slice catalog `slices`: each unclaimed module leaves the canonical
    /// modules, and each unclaimed feature tag joins the excluded tags.
    ///
    /// # Errors
    ///
    /// Either page holds no one claim or manifest, or one is malformed.
    pub fn effective(slices: &str, binding: &str) -> Result<Self, ClaimError> {
        let manifest = sole_fence(binding, "language-binding")?;
        let slice = text(&manifest, "slice")?;
        let unclaimed = match manifest.get("unclaimed") {
            None => Vec::new(),
            Some(_) => texts(&manifest, "unclaimed")?,
        };
        let canonical = canonical(slices, &slice)?;
        let (modules, tags): (Vec<String>, Vec<String>) = unclaimed
            .into_iter()
            .partition(|entry| canonical.modules.contains(entry));
        Ok(Self {
            modules: canonical
                .modules
                .iter()
                .filter(|module| !modules.contains(module))
                .cloned()
                .collect(),
            ..canonical.excluding(tags)
        })
    }

    /// The claim with `tags` added to its excluded tags, each once.
    fn excluding(self, tags: impl IntoIterator<Item = String>) -> Self {
        let exclude = tags.into_iter().fold(self.exclude, |mut exclude, tag| {
            if !exclude.contains(&tag) {
                exclude.push(tag);
            }
            exclude
        });
        Self { exclude, ..self }
    }
}

/// The capabilities of the one claim in `slices` that includes `slice`.
fn canonical(slices: &str, slice: &str) -> Result<Claim, ClaimError> {
    let claims = fences(slices, "json")
        .map(|fence| fence.and_then(|fence| capabilities(&fence)))
        .collect::<Result<Vec<_>, _>>()?;
    let matching: Vec<Claim> = claims
        .into_iter()
        .filter(|claim| claim.include.iter().any(|tag| tag == slice))
        .collect();
    match <[Claim; 1]>::try_from(matching) {
        Ok([claim]) => Ok(claim),
        Err(matching) => Err(ClaimError::new(format!(
            "the slice catalog holds {} claims including `{slice}`, not one",
            matching.len()
        ))),
    }
}

fn capabilities(fence: &Mapping) -> Result<Claim, ClaimError> {
    let capabilities = mapping(fence, "capabilities")?;
    let tags = match capabilities.get("caseTags") {
        None => Mapping::default(),
        Some(_) => mapping(capabilities, "caseTags")?.clone(),
    };
    let optional = |key: &str| match tags.get(key) {
        None => Ok(Vec::new()),
        Some(_) => texts(&tags, key),
    };
    Ok(Claim {
        modules: texts(capabilities, "modules")?,
        dialects: texts(capabilities, "dialects")?,
        case_shapes: texts(capabilities, "caseShapes")?,
        include: optional("include")?,
        exclude: optional("exclude")?,
        commands: texts(capabilities, "commands")?,
        provisioning: text(capabilities, "provisioning")?,
    })
}

/// The JSON mapping of the one block fenced as `info` in `page`.
fn sole_fence(page: &str, info: &str) -> Result<Mapping, ClaimError> {
    let found = fences(page, info).collect::<Result<Vec<_>, _>>()?;
    <[Mapping; 1]>::try_from(found)
        .map(|[fence]| fence)
        .map_err(|found| {
            ClaimError::new(format!(
                "the page holds {} `{info}` blocks, not one",
                found.len()
            ))
        })
}

/// The JSON mapping of each block fenced as `info` in `page`, in page order.
fn fences<'p>(
    page: &'p str,
    info: &'p str,
) -> impl Iterator<Item = Result<Mapping, ClaimError>> + 'p {
    let mut lines = page.lines();
    std::iter::from_fn(move || {
        lines
            .by_ref()
            .find(|line| line.trim_end() == format!("```{info}"))?;
        let body: Vec<&str> = lines
            .by_ref()
            .take_while(|line| line.trim_end() != "```")
            .collect();
        Some(
            parallax_yaml_json::parse_json(&body.join("\n"))
                .map_err(|error| {
                    ClaimError::new(format!("a `{info}` block is unreadable: {error}"))
                })
                .and_then(|value| match value {
                    JsonValue::Mapping(fence) => Ok(fence),
                    _ => Err(ClaimError::new(format!(
                        "a `{info}` block is not an object"
                    ))),
                }),
        )
    })
}

fn mapping<'m>(parent: &'m Mapping, key: &str) -> Result<&'m Mapping, ClaimError> {
    match parent.get(key) {
        Some(JsonValue::Mapping(mapping)) => Ok(mapping),
        _ => Err(ClaimError::new(format!("`{key}` is not an object"))),
    }
}

fn text(parent: &Mapping, key: &str) -> Result<String, ClaimError> {
    match parent.get(key) {
        Some(JsonValue::String(text)) => Ok(text.clone()),
        _ => Err(ClaimError::new(format!("`{key}` is not a string"))),
    }
}

fn texts(parent: &Mapping, key: &str) -> Result<Vec<String>, ClaimError> {
    let not_strings = || ClaimError::new(format!("`{key}` is not a list of strings"));
    match parent.get(key) {
        Some(JsonValue::Sequence(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(text) => Ok(text.clone()),
                _ => Err(not_strings()),
            })
            .collect(),
        _ => Err(not_strings()),
    }
}

#[cfg(test)]
#[path = "claim/tests.rs"]
mod tests;
