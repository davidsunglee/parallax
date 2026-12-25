//! The effective claim: the canonical claim of the slice the binding names,
//! less what the binding's manifest leaves unclaimed (`core/spec/slices.md`,
//! *Adopting a slice*).

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use parallax_yaml_json::{JsonValue, Mapping};

use crate::case::{CORPUS, Case, CaseError, is_yaml};

/// The binding page whose manifest narrows the claim, beneath the root.
const BINDING_PAGE: &str = "languages/rust/spec/rust.md";

/// The slice catalog the manifest narrows, beneath the root.
const SLICE_CATALOG: &str = "core/spec/slices.md";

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

/// The filter of a claim a case fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exclusion {
    /// The claim answers no case of the shape.
    Shape(String),
    /// The case's module tags the claim leaves out.
    Modules(Vec<String>),
    /// The case carries none of the claim's included tags.
    Missing(Vec<String>),
    /// The excluded tags the case carries.
    Excluded(Vec<String>),
}

/// Why the slice catalog, the binding's manifest or the corpus yields no
/// claim.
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

    /// The error of what stands at `path`, whose read failed with `error`.
    #[must_use]
    pub fn unreadable(path: &str, error: &io::Error) -> Self {
        Self::new(format!("cannot read {path}: {error}"))
    }
}

impl fmt::Display for ClaimError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for ClaimError {}

impl From<CaseError> for ClaimError {
    fn from(error: CaseError) -> Self {
        Self::new(error.to_string())
    }
}

impl Claim {
    /// The effective claim of the Rust binding in the checkout at `root`.
    ///
    /// # Errors
    ///
    /// Either page is unreadable, or they yield no claim as
    /// [`effective`](Self::effective) states.
    pub fn load(root: &Path) -> Result<Self, ClaimError> {
        let page = |path: &str| {
            fs::read_to_string(root.join(path))
                .map_err(|error| ClaimError::unreadable(path, &error))
        };
        Self::effective(&page(SLICE_CATALOG)?, &page(BINDING_PAGE)?)
    }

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

    /// The first filter `case` fails, in the adapter contract's order: its
    /// shape, its module tags, and the included and excluded tags. None where
    /// the claim selects it.
    #[must_use]
    pub fn excludes(&self, case: &Case) -> Option<Exclusion> {
        let modules: Vec<String> = case
            .module_tags()
            .filter(|tag| !self.modules.iter().any(|module| module == tag))
            .map(str::to_owned)
            .collect();
        let excluded: Vec<String> = case
            .tags
            .iter()
            .filter(|tag| self.exclude.contains(tag))
            .cloned()
            .collect();
        if !self.case_shapes.contains(&case.shape) {
            Some(Exclusion::Shape(case.shape.clone()))
        } else if !modules.is_empty() {
            Some(Exclusion::Modules(modules))
        } else if !self.include.is_empty()
            && !case.tags.iter().any(|tag| self.include.contains(tag))
        {
            Some(Exclusion::Missing(self.include.clone()))
        } else if !excluded.is_empty() {
            Some(Exclusion::Excluded(excluded))
        } else {
            None
        }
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

/// Every case of the checkout at `root` its binding's effective claim
/// selects, by path.
///
/// # Errors
///
/// The claim is not one [`Claim::load`] reads, or the corpus or a case in it is
/// unreadable.
pub fn claimed_cases(root: &Path) -> Result<Vec<Case>, ClaimError> {
    let claim = Claim::load(root)?;
    let unreadable =
        |path: &Path, error: &io::Error| ClaimError::unreadable(&path.display().to_string(), error);
    let root = root
        .canonicalize()
        .map_err(|error| unreadable(root, &error))?;
    let corpus = root.join(CORPUS);
    let mut paths = files(&corpus).map_err(|error| unreadable(&corpus, &error))?;
    paths.sort();
    let mut cases = Vec::new();
    for path in paths {
        let case = Case::read(&root, &path)?;
        if claim.excludes(&case).is_none() {
            cases.push(case);
        }
    }
    Ok(cases)
}

/// The YAML files beneath `directory`, at any depth.
fn files(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else if is_yaml(&path) {
            found.push(path);
        }
    }
    Ok(found)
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
