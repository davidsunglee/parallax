//! The schema phase: an evaluator of exactly the Draft 2020-12 keywords the
//! canonical metamodel schema uses, reporting violations by core's rules.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::LazyLock;

use parallax_yaml_json::{JsonValue, Mapping};
use regex::Regex;

use crate::violation::{PathSegment, Violation};

#[expect(
    clippy::expect_used,
    reason = "the schema is embedded at compile time and a unit test parses it"
)]
pub(crate) static SCHEMA: LazyLock<Schema> = LazyLock::new(|| {
    Schema::parse(include_str!(
        "../../../../../core/schemas/metamodel.schema.json"
    ))
    .expect("the embedded metamodel schema parses")
});

const ANNOTATIONS: [&str; 6] = [
    "$schema",
    "$id",
    "title",
    "description",
    "$comment",
    "default",
];
const DEFS_PREFIX: &str = "#/$defs/";

pub(crate) struct Schema {
    root: Subschema,
    defs: BTreeMap<String, Subschema>,
}

/// A schema the evaluator cannot evaluate.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SchemaDefect(String);

impl fmt::Display for SchemaDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

struct Subschema {
    assertions: Vec<Assertion>,
    applicators: Vec<Applicator>,
}

/// A keyword that reports one violation at the value it applies to.
enum Assertion {
    Type(JsonType),
    Const(JsonValue),
    Enum(Vec<JsonValue>),
    Pattern(Regex),
    MinLength(usize),
    Minimum(JsonValue),
    Maximum(JsonValue),
    Required(Vec<String>),
    ClosedProperties(Vec<String>),
    MinItems(usize),
    Contains {
        schema: Box<Subschema>,
        min: usize,
        max: Option<usize>,
    },
}

/// A keyword whose subschemas report at their own locations, or a branching
/// keyword that collapses to one violation at its own location.
enum Applicator {
    Properties(Vec<(String, Subschema)>),
    Items(Box<Subschema>),
    AllOf(Vec<Subschema>),
    Conditional {
        condition: Box<Subschema>,
        then: Option<Box<Subschema>>,
        otherwise: Option<Box<Subschema>>,
    },
    Ref(String),
    AnyOf(Vec<Subschema>),
    OneOf(Vec<Subschema>),
    Not(Box<Subschema>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsonType {
    Null,
    Boolean,
    Object,
    Array,
    Number,
    Integer,
    String,
}

impl Schema {
    pub(crate) fn parse(text: &str) -> Result<Self, SchemaDefect> {
        let schema = parallax_yaml_json::parse_json(text)
            .map_err(|error| SchemaDefect(format!("the schema is not JSON: {error}")))?;
        let root = object(&schema)?;
        let empty = Mapping::default();
        let defs = match root.get("$defs") {
            Some(defs) => object(defs)?,
            None => &empty,
        };
        let reader = Reader {
            def_names: defs.iter().map(|(name, _)| name).collect(),
        };
        Ok(Self {
            root: reader.subschema(&schema, true)?,
            defs: defs
                .iter()
                .map(|(name, def)| Ok((name.to_owned(), reader.subschema(def, false)?)))
                .collect::<Result<_, SchemaDefect>>()?,
        })
    }

    /// Every violation in the value, in no particular order.
    pub(crate) fn violations(&self, value: &JsonValue) -> Vec<Violation> {
        self.judge(&self.root, value, &[])
    }

    fn judge(
        &self,
        subschema: &Subschema,
        value: &JsonValue,
        path: &[PathSegment],
    ) -> Vec<Violation> {
        let asserted = subschema.assertions.iter().filter_map(|assertion| {
            self.assert(assertion, value)
                .map(|(rule, message)| Violation::new(path.to_vec(), rule, message))
        });
        let applied = subschema
            .applicators
            .iter()
            .flat_map(|applicator| self.apply(applicator, value, path));
        asserted.chain(applied).collect()
    }

    fn valid(&self, subschema: &Subschema, value: &JsonValue) -> bool {
        self.judge(subschema, value, &[]).is_empty()
    }

    /// The rule and message of a failed assertion.
    fn assert(&self, assertion: &Assertion, value: &JsonValue) -> Option<(&'static str, String)> {
        let failed = |rule: &'static str, holds: bool, message: &dyn Fn() -> String| {
            (!holds).then(|| (rule, message()))
        };
        match (assertion, value) {
            (Assertion::Type(expected), _) => failed("type", expected.admits(value), &|| {
                format!("{} is not of type {}", brief(value), expected.name())
            }),
            (Assertion::Const(expected), _) => {
                failed("const", json_equal(value, expected), &|| {
                    format!("{} was expected", brief(expected))
                })
            }
            (Assertion::Enum(allowed), _) => failed(
                "enum",
                allowed.iter().any(|candidate| json_equal(value, candidate)),
                &|| format!("{} is not one of the allowed values", brief(value)),
            ),
            (Assertion::Pattern(pattern), JsonValue::String(text)) => {
                failed("pattern", pattern.is_match(text), &|| {
                    format!("{text:?} does not match {:?}", pattern.as_str())
                })
            }
            (Assertion::MinLength(min), JsonValue::String(text)) => {
                failed("minLength", text.chars().count() >= *min, &|| {
                    format!("{text:?} is shorter than {min} characters")
                })
            }
            (Assertion::Minimum(minimum), JsonValue::Integer(_) | JsonValue::Float(_)) => failed(
                "minimum",
                value.numeric_cmp(minimum) != Some(Ordering::Less),
                &|| {
                    format!(
                        "{} is less than the minimum of {}",
                        brief(value),
                        brief(minimum)
                    )
                },
            ),
            (Assertion::Maximum(maximum), JsonValue::Integer(_) | JsonValue::Float(_)) => failed(
                "maximum",
                value.numeric_cmp(maximum) != Some(Ordering::Greater),
                &|| {
                    format!(
                        "{} is greater than the maximum of {}",
                        brief(value),
                        brief(maximum)
                    )
                },
            ),
            (Assertion::Required(names), JsonValue::Mapping(mapping)) => {
                let missing: Vec<&str> = names
                    .iter()
                    .map(String::as_str)
                    .filter(|name| mapping.get(name).is_none())
                    .collect();
                failed("required", missing.is_empty(), &|| {
                    format!("required members are missing: {}", missing.join(", "))
                })
            }
            (Assertion::ClosedProperties(known), JsonValue::Mapping(mapping)) => {
                let extra: Vec<&str> = mapping
                    .iter()
                    .map(|(key, _)| key)
                    .filter(|key| !known.iter().any(|name| name == key))
                    .collect();
                failed("additionalProperties", extra.is_empty(), &|| {
                    format!("members are not allowed: {}", extra.join(", "))
                })
            }
            (Assertion::MinItems(min), JsonValue::Sequence(items)) => {
                failed("minItems", items.len() >= *min, &|| {
                    format!("{} items are fewer than {min}", items.len())
                })
            }
            (Assertion::Contains { schema, min, max }, JsonValue::Sequence(items)) => {
                self.contains(schema, *min, *max, items)
            }
            _ => None,
        }
    }

    /// Reports as the reference validator does: `maxContains` when too many
    /// items match, `contains` when none does, `minContains` when too few do.
    fn contains(
        &self,
        schema: &Subschema,
        min: usize,
        max: Option<usize>,
        items: &[JsonValue],
    ) -> Option<(&'static str, String)> {
        let matched = items.iter().filter(|item| self.valid(schema, item)).count();
        if let Some(max) = max.filter(|max| matched > *max) {
            Some((
                "maxContains",
                format!("{matched} items match, more than {max}"),
            ))
        } else if matched >= min {
            None
        } else if matched == 0 {
            Some(("contains", "no item matches".to_owned()))
        } else {
            Some((
                "minContains",
                format!("{matched} items match, fewer than {min}"),
            ))
        }
    }

    fn apply(
        &self,
        applicator: &Applicator,
        value: &JsonValue,
        path: &[PathSegment],
    ) -> Vec<Violation> {
        let collapsed = |rule: &'static str, holds: bool, message: &str| {
            if holds {
                Vec::new()
            } else {
                vec![Violation::new(path.to_vec(), rule, message.to_owned())]
            }
        };
        match (applicator, value) {
            (Applicator::Properties(properties), JsonValue::Mapping(mapping)) => properties
                .iter()
                .filter_map(|(name, subschema)| {
                    mapping.get(name).map(|member| {
                        (
                            child(path, PathSegment::Name(name.clone())),
                            subschema,
                            member,
                        )
                    })
                })
                .flat_map(|(path, subschema, member)| self.judge(subschema, member, &path))
                .collect(),
            (Applicator::Items(subschema), JsonValue::Sequence(items)) => items
                .iter()
                .enumerate()
                .flat_map(|(index, item)| {
                    self.judge(subschema, item, &child(path, PathSegment::Index(index)))
                })
                .collect(),
            (Applicator::AllOf(subschemas), _) => subschemas
                .iter()
                .flat_map(|subschema| self.judge(subschema, value, path))
                .collect(),
            (
                Applicator::Conditional {
                    condition,
                    then,
                    otherwise,
                },
                _,
            ) => (if self.valid(condition, value) {
                then
            } else {
                otherwise
            })
            .as_deref()
            .map_or_else(Vec::new, |subschema| self.judge(subschema, value, path)),
            (Applicator::Ref(name), _) => self
                .defs
                .get(name)
                .map_or_else(Vec::new, |subschema| self.judge(subschema, value, path)),
            (Applicator::AnyOf(subschemas), _) => collapsed(
                "anyOf",
                subschemas
                    .iter()
                    .any(|subschema| self.valid(subschema, value)),
                "the value matches none of the alternatives",
            ),
            (Applicator::OneOf(subschemas), _) => collapsed(
                "oneOf",
                subschemas
                    .iter()
                    .filter(|subschema| self.valid(subschema, value))
                    .count()
                    == 1,
                "the value does not match exactly one alternative",
            ),
            (Applicator::Not(subschema), _) => collapsed(
                "not",
                !self.valid(subschema, value),
                "the value matches a forbidden schema",
            ),
            _ => Vec::new(),
        }
    }
}

fn child(path: &[PathSegment], segment: PathSegment) -> Vec<PathSegment> {
    path.iter().cloned().chain([segment]).collect()
}

/// Reads schema objects, knowing which `$ref` targets exist.
struct Reader<'s> {
    def_names: HashSet<&'s str>,
}

impl Reader<'_> {
    fn subschema(&self, schema: &JsonValue, root: bool) -> Result<Subschema, SchemaDefect> {
        let keywords = object(schema)?;
        let assertions = keywords
            .iter()
            .filter_map(|(keyword, value)| self.assertion(keywords, keyword, value).transpose())
            .collect::<Result<_, _>>()?;
        let applicators = keywords
            .iter()
            .filter_map(|(keyword, value)| self.applicator(keywords, keyword, value).transpose())
            .collect::<Result<_, _>>()?;
        keywords
            .iter()
            .map(|(keyword, _)| keyword)
            .find(|keyword| !known(keywords, keyword, root))
            .map_or(Ok(()), |keyword| {
                Err(SchemaDefect(format!(
                    "the evaluator does not evaluate {keyword:?}"
                )))
            })?;
        Ok(Subschema {
            assertions,
            applicators,
        })
    }

    fn assertion(
        &self,
        keywords: &Mapping,
        keyword: &str,
        value: &JsonValue,
    ) -> Result<Option<Assertion>, SchemaDefect> {
        Ok(Some(match keyword {
            "type" => Assertion::Type(JsonType::named(string(value)?)?),
            "const" => Assertion::Const(value.clone()),
            "enum" => Assertion::Enum(sequence(value)?.to_vec()),
            "pattern" => Assertion::Pattern(
                Regex::new(string(value)?)
                    .map_err(|error| SchemaDefect(format!("pattern is not a regex: {error}")))?,
            ),
            "minLength" => Assertion::MinLength(count(value)?),
            "minimum" => Assertion::Minimum(bound(keyword, value)?),
            "maximum" => Assertion::Maximum(bound(keyword, value)?),
            "required" => Assertion::Required(
                sequence(value)?
                    .iter()
                    .map(|name| string(name).map(str::to_owned))
                    .collect::<Result<_, _>>()?,
            ),
            "additionalProperties" => match value {
                JsonValue::Bool(false) => Assertion::ClosedProperties(
                    keywords
                        .get("properties")
                        .map(object)
                        .transpose()?
                        .map_or_else(Vec::new, |properties| {
                            properties.iter().map(|(name, _)| name.to_owned()).collect()
                        }),
                ),
                JsonValue::Bool(true) => return Ok(None),
                _ => {
                    return Err(SchemaDefect(
                        "additionalProperties must be a boolean".to_owned(),
                    ));
                }
            },
            "minItems" => Assertion::MinItems(count(value)?),
            "contains" => Assertion::Contains {
                schema: Box::new(self.subschema(value, false)?),
                min: keywords
                    .get("minContains")
                    .map(count)
                    .transpose()?
                    .unwrap_or(1),
                max: keywords.get("maxContains").map(count).transpose()?,
            },
            _ => return Ok(None),
        }))
    }

    fn applicator(
        &self,
        keywords: &Mapping,
        keyword: &str,
        value: &JsonValue,
    ) -> Result<Option<Applicator>, SchemaDefect> {
        let boxed = |schema: &JsonValue| self.subschema(schema, false).map(Box::new);
        let optional = |name: &str| keywords.get(name).map(boxed).transpose();
        Ok(Some(match keyword {
            "properties" => Applicator::Properties(
                object(value)?
                    .iter()
                    .map(|(name, schema)| Ok((name.to_owned(), self.subschema(schema, false)?)))
                    .collect::<Result<_, SchemaDefect>>()?,
            ),
            "items" => Applicator::Items(boxed(value)?),
            "allOf" => Applicator::AllOf(self.subschemas(value)?),
            "anyOf" => Applicator::AnyOf(self.subschemas(value)?),
            "oneOf" => Applicator::OneOf(self.subschemas(value)?),
            "not" => Applicator::Not(boxed(value)?),
            "if" => Applicator::Conditional {
                condition: boxed(value)?,
                then: optional("then")?,
                otherwise: optional("else")?,
            },
            "$ref" => Applicator::Ref(self.reference(string(value)?)?),
            _ => return Ok(None),
        }))
    }

    fn subschemas(&self, value: &JsonValue) -> Result<Vec<Subschema>, SchemaDefect> {
        sequence(value)?
            .iter()
            .map(|schema| self.subschema(schema, false))
            .collect()
    }

    fn reference(&self, target: &str) -> Result<String, SchemaDefect> {
        target
            .strip_prefix(DEFS_PREFIX)
            .filter(|name| self.def_names.contains(name))
            .map(str::to_owned)
            .ok_or_else(|| SchemaDefect(format!("$ref {target:?} names no definition")))
    }
}

/// Whether the evaluator accounts for a keyword where it appears.
fn known(keywords: &Mapping, keyword: &str, root: bool) -> bool {
    const EVALUATED: [&str; 19] = [
        "type",
        "const",
        "enum",
        "pattern",
        "minLength",
        "minimum",
        "maximum",
        "required",
        "additionalProperties",
        "minItems",
        "contains",
        "properties",
        "items",
        "allOf",
        "anyOf",
        "oneOf",
        "not",
        "if",
        "$ref",
    ];
    let companion = |owner: &str| keywords.get(owner).is_some();
    EVALUATED.contains(&keyword)
        || ANNOTATIONS.contains(&keyword)
        || (root && keyword == "$defs")
        || (matches!(keyword, "then" | "else") && companion("if"))
        || (matches!(keyword, "minContains" | "maxContains") && companion("contains"))
}

impl JsonType {
    fn named(name: &str) -> Result<Self, SchemaDefect> {
        Ok(match name {
            "null" => Self::Null,
            "boolean" => Self::Boolean,
            "object" => Self::Object,
            "array" => Self::Array,
            "number" => Self::Number,
            "integer" => Self::Integer,
            "string" => Self::String,
            _ => return Err(SchemaDefect(format!("type {name:?} is not a JSON type"))),
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Boolean => "boolean",
            Self::Object => "object",
            Self::Array => "array",
            Self::Number => "number",
            Self::Integer => "integer",
            Self::String => "string",
        }
    }

    /// An integer is any number with a zero fractional part, as Draft 2020-12 says.
    fn admits(self, value: &JsonValue) -> bool {
        match (self, value) {
            (Self::Null, JsonValue::Null)
            | (Self::Boolean, JsonValue::Bool(_))
            | (Self::Object, JsonValue::Mapping(_))
            | (Self::Array, JsonValue::Sequence(_))
            | (Self::String, JsonValue::String(_))
            | (Self::Number | Self::Integer, JsonValue::Integer(_))
            | (Self::Number, JsonValue::Float(_)) => true,
            (Self::Integer, JsonValue::Float(value)) => value.to_f64().fract() == 0.0,
            _ => false,
        }
    }
}

/// JSON Schema equality: numbers by value, so `1` equals `1.0`, and objects
/// regardless of member order.
fn json_equal(left: &JsonValue, right: &JsonValue) -> bool {
    match (left, right) {
        (
            JsonValue::Integer(_) | JsonValue::Float(_),
            JsonValue::Integer(_) | JsonValue::Float(_),
        ) => left.numeric_cmp(right) == Some(Ordering::Equal),
        (JsonValue::Sequence(left), JsonValue::Sequence(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| json_equal(left, right))
        }
        (JsonValue::Mapping(left), JsonValue::Mapping(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right.get(key).is_some_and(|other| json_equal(value, other))
                })
        }
        _ => left == right,
    }
}

fn bound(keyword: &str, value: &JsonValue) -> Result<JsonValue, SchemaDefect> {
    match value {
        JsonValue::Integer(_) | JsonValue::Float(_) => Ok(value.clone()),
        _ => Err(SchemaDefect(format!("{keyword} must be a number"))),
    }
}

fn brief(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_owned(),
        JsonValue::Bool(value) => value.to_string(),
        JsonValue::Integer(value) => value.to_string(),
        JsonValue::Float(value) => value.to_string(),
        JsonValue::String(value) => format!("{value:?}"),
        JsonValue::Sequence(_) => "an array".to_owned(),
        JsonValue::Mapping(_) => "an object".to_owned(),
    }
}

fn object(value: &JsonValue) -> Result<&Mapping, SchemaDefect> {
    match value {
        JsonValue::Mapping(mapping) => Ok(mapping),
        _ => Err(SchemaDefect(format!(
            "{} is not a schema object",
            brief(value)
        ))),
    }
}

fn sequence(value: &JsonValue) -> Result<&[JsonValue], SchemaDefect> {
    match value {
        JsonValue::Sequence(items) => Ok(items),
        _ => Err(SchemaDefect(format!("{} is not an array", brief(value)))),
    }
}

fn string(value: &JsonValue) -> Result<&str, SchemaDefect> {
    match value {
        JsonValue::String(text) => Ok(text),
        _ => Err(SchemaDefect(format!("{} is not a string", brief(value)))),
    }
}

fn count(value: &JsonValue) -> Result<usize, SchemaDefect> {
    match value {
        JsonValue::Integer(count) => count.as_i64().and_then(|count| usize::try_from(count).ok()),
        _ => None,
    }
    .ok_or_else(|| SchemaDefect(format!("{} is not a non-negative integer", brief(value))))
}

#[cfg(test)]
mod tests;
