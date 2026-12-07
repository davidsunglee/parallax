//! The schema phase: an evaluator of exactly the Draft 2020-12 keywords the
//! canonical metamodel schema uses, reporting violations by core's rules.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::LazyLock;

use parallax_yaml_json::{Document, Mapping};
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
    root: Node,
    defs: BTreeMap<String, Node>,
}

/// A schema the evaluator cannot evaluate.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SchemaDefect(String);

impl fmt::Display for SchemaDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

struct Node {
    assertions: Vec<Assertion>,
    applicators: Vec<Applicator>,
}

/// A keyword that reports one violation at the value it applies to.
enum Assertion {
    Type(JsonType),
    Const(Document),
    Enum(Vec<Document>),
    Pattern(Regex),
    MinLength(usize),
    Minimum(Document),
    Required(Vec<String>),
    ClosedProperties(Vec<String>),
    MinItems(usize),
    Contains {
        schema: Box<Node>,
        min: usize,
        max: Option<usize>,
    },
}

/// A keyword whose subschemas report at their own locations, or a branching
/// keyword that collapses to one violation at its own location.
enum Applicator {
    Properties(Vec<(String, Node)>),
    Items(Box<Node>),
    AllOf(Vec<Node>),
    Conditional {
        condition: Box<Node>,
        then: Option<Box<Node>>,
        otherwise: Option<Box<Node>>,
    },
    Ref(String),
    AnyOf(Vec<Node>),
    OneOf(Vec<Node>),
    Not(Box<Node>),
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
        let document = parallax_yaml_json::parse_json(text)
            .map_err(|error| SchemaDefect(format!("the schema is not JSON: {error}")))?;
        let root = object(&document)?;
        let empty = Mapping::default();
        let defs = match root.get("$defs") {
            Some(defs) => object(defs)?,
            None => &empty,
        };
        let reader = Reader {
            def_names: defs.iter().map(|(name, _)| name).collect(),
        };
        Ok(Self {
            root: reader.node(&document, true)?,
            defs: defs
                .iter()
                .map(|(name, def)| Ok((name.to_owned(), reader.node(def, false)?)))
                .collect::<Result<_, SchemaDefect>>()?,
        })
    }

    /// Every violation in the document, in no particular order.
    pub(crate) fn violations(&self, document: &Document) -> Vec<Violation> {
        self.judge(&self.root, document, &[])
    }

    fn judge(&self, node: &Node, value: &Document, path: &[PathSegment]) -> Vec<Violation> {
        let asserted = node.assertions.iter().filter_map(|assertion| {
            self.assert(assertion, value)
                .map(|(rule, message)| Violation::new(path.to_vec(), rule, message))
        });
        let applied = node
            .applicators
            .iter()
            .flat_map(|applicator| self.apply(applicator, value, path));
        asserted.chain(applied).collect()
    }

    fn valid(&self, node: &Node, value: &Document) -> bool {
        self.judge(node, value, &[]).is_empty()
    }

    /// The rule and message of a failed assertion.
    fn assert(&self, assertion: &Assertion, value: &Document) -> Option<(&'static str, String)> {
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
            (Assertion::Pattern(pattern), Document::String(text)) => {
                failed("pattern", pattern.is_match(text), &|| {
                    format!("{text:?} does not match {:?}", pattern.as_str())
                })
            }
            (Assertion::MinLength(min), Document::String(text)) => {
                failed("minLength", text.chars().count() >= *min, &|| {
                    format!("{text:?} is shorter than {min} characters")
                })
            }
            (Assertion::Minimum(minimum), Document::Integer(_) | Document::Float(_)) => {
                failed("minimum", !less_than(value, minimum), &|| {
                    format!(
                        "{} is less than the minimum of {}",
                        brief(value),
                        brief(minimum)
                    )
                })
            }
            (Assertion::Required(names), Document::Mapping(mapping)) => {
                let missing: Vec<&str> = names
                    .iter()
                    .map(String::as_str)
                    .filter(|name| mapping.get(name).is_none())
                    .collect();
                failed("required", missing.is_empty(), &|| {
                    format!("required members are missing: {}", missing.join(", "))
                })
            }
            (Assertion::ClosedProperties(known), Document::Mapping(mapping)) => {
                let extra: Vec<&str> = mapping
                    .iter()
                    .map(|(key, _)| key)
                    .filter(|key| !known.iter().any(|name| name == key))
                    .collect();
                failed("additionalProperties", extra.is_empty(), &|| {
                    format!("members are not allowed: {}", extra.join(", "))
                })
            }
            (Assertion::MinItems(min), Document::Sequence(items)) => {
                failed("minItems", items.len() >= *min, &|| {
                    format!("{} items are fewer than {min}", items.len())
                })
            }
            (Assertion::Contains { schema, min, max }, Document::Sequence(items)) => {
                self.contains(schema, *min, *max, items)
            }
            _ => None,
        }
    }

    /// Reports as the reference validator does: `maxContains` when too many
    /// items match, `contains` when none does, `minContains` when too few do.
    fn contains(
        &self,
        schema: &Node,
        min: usize,
        max: Option<usize>,
        items: &[Document],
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
        value: &Document,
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
            (Applicator::Properties(properties), Document::Mapping(mapping)) => properties
                .iter()
                .filter_map(|(name, node)| {
                    mapping
                        .get(name)
                        .map(|member| (child(path, PathSegment::Name(name.clone())), node, member))
                })
                .flat_map(|(path, node, member)| self.judge(node, member, &path))
                .collect(),
            (Applicator::Items(node), Document::Sequence(items)) => items
                .iter()
                .enumerate()
                .flat_map(|(index, item)| {
                    self.judge(node, item, &child(path, PathSegment::Index(index)))
                })
                .collect(),
            (Applicator::AllOf(nodes), _) => nodes
                .iter()
                .flat_map(|node| self.judge(node, value, path))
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
            .map_or_else(Vec::new, |node| self.judge(node, value, path)),
            (Applicator::Ref(name), _) => self
                .defs
                .get(name)
                .map_or_else(Vec::new, |node| self.judge(node, value, path)),
            (Applicator::AnyOf(nodes), _) => collapsed(
                "anyOf",
                nodes.iter().any(|node| self.valid(node, value)),
                "the value matches none of the alternatives",
            ),
            (Applicator::OneOf(nodes), _) => collapsed(
                "oneOf",
                nodes.iter().filter(|node| self.valid(node, value)).count() == 1,
                "the value does not match exactly one alternative",
            ),
            (Applicator::Not(node), _) => collapsed(
                "not",
                !self.valid(node, value),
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
    fn node(&self, schema: &Document, root: bool) -> Result<Node, SchemaDefect> {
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
        Ok(Node {
            assertions,
            applicators,
        })
    }

    fn assertion(
        &self,
        keywords: &Mapping,
        keyword: &str,
        value: &Document,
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
            "minimum" => match value {
                Document::Integer(_) | Document::Float(_) => Assertion::Minimum(value.clone()),
                _ => return Err(SchemaDefect("minimum must be a number".to_owned())),
            },
            "required" => Assertion::Required(
                sequence(value)?
                    .iter()
                    .map(|name| string(name).map(str::to_owned))
                    .collect::<Result<_, _>>()?,
            ),
            "additionalProperties" => match value {
                Document::Bool(false) => Assertion::ClosedProperties(
                    keywords
                        .get("properties")
                        .map(object)
                        .transpose()?
                        .map_or_else(Vec::new, |properties| {
                            properties.iter().map(|(name, _)| name.to_owned()).collect()
                        }),
                ),
                Document::Bool(true) => return Ok(None),
                _ => {
                    return Err(SchemaDefect(
                        "additionalProperties must be a boolean".to_owned(),
                    ));
                }
            },
            "minItems" => Assertion::MinItems(count(value)?),
            "contains" => Assertion::Contains {
                schema: Box::new(self.node(value, false)?),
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
        value: &Document,
    ) -> Result<Option<Applicator>, SchemaDefect> {
        let boxed = |schema: &Document| self.node(schema, false).map(Box::new);
        let optional = |name: &str| keywords.get(name).map(boxed).transpose();
        Ok(Some(match keyword {
            "properties" => Applicator::Properties(
                object(value)?
                    .iter()
                    .map(|(name, schema)| Ok((name.to_owned(), self.node(schema, false)?)))
                    .collect::<Result<_, SchemaDefect>>()?,
            ),
            "items" => Applicator::Items(boxed(value)?),
            "allOf" => Applicator::AllOf(self.nodes(value)?),
            "anyOf" => Applicator::AnyOf(self.nodes(value)?),
            "oneOf" => Applicator::OneOf(self.nodes(value)?),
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

    fn nodes(&self, value: &Document) -> Result<Vec<Node>, SchemaDefect> {
        sequence(value)?
            .iter()
            .map(|schema| self.node(schema, false))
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
    const EVALUATED: [&str; 18] = [
        "type",
        "const",
        "enum",
        "pattern",
        "minLength",
        "minimum",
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
    fn admits(self, value: &Document) -> bool {
        match (self, value) {
            (Self::Null, Document::Null)
            | (Self::Boolean, Document::Bool(_))
            | (Self::Object, Document::Mapping(_))
            | (Self::Array, Document::Sequence(_))
            | (Self::String, Document::String(_))
            | (Self::Number | Self::Integer, Document::Integer(_))
            | (Self::Number, Document::Float(_)) => true,
            (Self::Integer, Document::Float(value)) => value.fract() == 0.0,
            _ => false,
        }
    }
}

/// JSON Schema equality: numbers by value, so `1` equals `1.0`, and objects
/// regardless of member order.
#[expect(
    clippy::float_cmp,
    reason = "JSON Schema equality compares numbers exactly"
)]
fn json_equal(left: &Document, right: &Document) -> bool {
    match (left, right) {
        (Document::Integer(left), Document::Integer(right)) => left == right,
        (Document::Sequence(left), Document::Sequence(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| json_equal(left, right))
        }
        (Document::Mapping(left), Document::Mapping(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right.get(key).is_some_and(|other| json_equal(value, other))
                })
        }
        _ => match (number(left), number(right)) {
            (Some(left), Some(right)) => left == right,
            _ => left == right,
        },
    }
}

fn less_than(value: &Document, bound: &Document) -> bool {
    match (value, bound) {
        (Document::Integer(value), Document::Integer(bound)) => value < bound,
        _ => number(value) < number(bound),
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Draft 2020-12 compares numbers by value; the schema's bounds are small"
)]
fn number(value: &Document) -> Option<f64> {
    match value {
        Document::Integer(value) => Some(*value as f64),
        Document::Float(value) => Some(*value),
        _ => None,
    }
}

fn brief(value: &Document) -> String {
    match value {
        Document::Null => "null".to_owned(),
        Document::Bool(value) => value.to_string(),
        Document::Integer(value) => value.to_string(),
        Document::Float(value) => value.to_string(),
        Document::String(value) => format!("{value:?}"),
        Document::Sequence(_) => "an array".to_owned(),
        Document::Mapping(_) => "an object".to_owned(),
    }
}

fn object(value: &Document) -> Result<&Mapping, SchemaDefect> {
    match value {
        Document::Mapping(mapping) => Ok(mapping),
        _ => Err(SchemaDefect(format!(
            "{} is not a schema object",
            brief(value)
        ))),
    }
}

fn sequence(value: &Document) -> Result<&[Document], SchemaDefect> {
    match value {
        Document::Sequence(items) => Ok(items),
        _ => Err(SchemaDefect(format!("{} is not an array", brief(value)))),
    }
}

fn string(value: &Document) -> Result<&str, SchemaDefect> {
    match value {
        Document::String(text) => Ok(text),
        _ => Err(SchemaDefect(format!("{} is not a string", brief(value)))),
    }
}

fn count(value: &Document) -> Result<usize, SchemaDefect> {
    match value {
        Document::Integer(count) => usize::try_from(*count).ok(),
        _ => None,
    }
    .ok_or_else(|| SchemaDefect(format!("{} is not a non-negative integer", brief(value))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::violation::Violations;

    fn judged(schema: &str, document: &str) -> Vec<(String, &'static str)> {
        let schema = Schema::parse(schema).unwrap();
        let document = parallax_yaml_json::parse_json(document).unwrap();
        Violations::from_unordered(schema.violations(&document)).map_or_else(
            Vec::new,
            |violations| {
                violations
                    .iter()
                    .map(|violation| {
                        let path = violation
                            .path()
                            .iter()
                            .map(|segment| match segment {
                                PathSegment::Name(name) => name.clone(),
                                PathSegment::Index(index) => index.to_string(),
                            })
                            .collect::<Vec<_>>()
                            .join("/");
                        (path, violation.rule())
                    })
                    .collect()
            },
        )
    }

    fn no_violations() -> Vec<(String, &'static str)> {
        Vec::new()
    }

    fn at_root(rule: &'static str) -> Vec<(String, &'static str)> {
        vec![(String::new(), rule)]
    }

    fn defect(schema: &str) -> String {
        Schema::parse(schema).err().unwrap().to_string()
    }

    #[test]
    fn the_embedded_schema_parses() {
        assert!(LazyLock::force(&SCHEMA).defs.contains_key("entity"));
    }

    #[test]
    fn a_schema_using_a_keyword_the_evaluator_does_not_evaluate_is_refused() {
        for (schema, message) in [
            (
                r#"{"maxItems": 1}"#,
                "the evaluator does not evaluate \"maxItems\"",
            ),
            (
                r#"{"then": {}}"#,
                "the evaluator does not evaluate \"then\"",
            ),
            (
                r#"{"minContains": 0}"#,
                "the evaluator does not evaluate \"minContains\"",
            ),
            (
                r#"{"properties": {"a": {"$defs": {}}}}"#,
                "the evaluator does not evaluate \"$defs\"",
            ),
        ] {
            assert_eq!(defect(schema), message, "{schema}");
        }
    }

    #[test]
    fn a_keyword_with_a_value_of_the_wrong_shape_is_refused() {
        for (schema, message) in [
            (
                "[",
                "the schema is not JSON: json syntax error at line 1, column 1: EOF while parsing a list",
            ),
            ("true", "true is not a schema object"),
            (r#"{"type": "float"}"#, "type \"float\" is not a JSON type"),
            (r#"{"type": ["string"]}"#, "an array is not a string"),
            (r#"{"enum": "a"}"#, "\"a\" is not an array"),
            (r#"{"pattern": "("}"#, "pattern is not a regex"),
            (r#"{"minimum": "1"}"#, "minimum must be a number"),
            (r#"{"minLength": -1}"#, "-1 is not a non-negative integer"),
            (r#"{"minItems": 1.0}"#, "1 is not a non-negative integer"),
            (r#"{"required": [1]}"#, "1 is not a string"),
            (
                r#"{"additionalProperties": {}}"#,
                "additionalProperties must be a boolean",
            ),
            (
                r#"{"additionalProperties": false, "properties": []}"#,
                "an array is not a schema object",
            ),
            (
                r##"{"$ref": "#/$defs/missing", "$defs": {}}"##,
                "$ref \"#/$defs/missing\" names no definition",
            ),
            (
                r#"{"$ref": "other.json"}"#,
                "$ref \"other.json\" names no definition",
            ),
            (r#"{"$defs": []}"#, "an array is not a schema object"),
            (
                r#"{"$defs": {"a": {"foo": 1}}}"#,
                "the evaluator does not evaluate \"foo\"",
            ),
        ] {
            assert!(
                defect(schema).starts_with(message),
                "{schema}: {}",
                defect(schema)
            );
        }
    }

    #[test]
    fn annotations_are_accepted_and_ignored() {
        let schema = r#"{"$schema": "s", "$id": "i", "title": "t", "description": "d", "$comment": "c", "default": 1, "additionalProperties": true}"#;
        assert_eq!(judged(schema, r#"{"anything": 1}"#), no_violations());
    }

    #[test]
    fn type_follows_draft_2020_12_including_integral_floats() {
        let integer = r#"{"type": "integer"}"#;
        for document in ["1", "-1.0", "1e2"] {
            assert_eq!(judged(integer, document), no_violations(), "{document}");
        }
        for document in ["1.5", "\"1\"", "true", "null"] {
            assert_eq!(judged(integer, document), at_root("type"), "{document}");
        }
        for (name, admitted, refused) in [
            ("number", "1.5", "\"1\""),
            ("number", "2", "null"),
            ("null", "null", "0"),
            ("boolean", "false", "0"),
            ("object", "{}", "[]"),
            ("array", "[]", "{}"),
            ("string", "\"\"", "1"),
        ] {
            let schema = format!(r#"{{"type": "{name}"}}"#);
            assert_eq!(
                judged(&schema, admitted),
                no_violations(),
                "{name} {admitted}"
            );
            assert_eq!(
                judged(&schema, refused),
                at_root("type"),
                "{name} {refused}"
            );
        }
    }

    #[test]
    fn const_and_enum_use_json_schema_equality() {
        let one = r#"{"const": 1}"#;
        assert_eq!(judged(one, "1.0"), no_violations());
        assert_eq!(judged(one, "true"), at_root("const"));
        assert_eq!(judged(one, "\"1\""), at_root("const"));
        let nested = r#"{"const": {"a": [1, "x"], "b": null}}"#;
        assert_eq!(
            judged(nested, r#"{"b": null, "a": [1.0, "x"]}"#),
            no_violations()
        );
        for document in [
            r#"{"a": [1, "x"]}"#,
            r#"{"a": [1, "x"], "c": null}"#,
            r#"{"a": [1], "b": null}"#,
            r#"{"a": [2, "x"], "b": null}"#,
        ] {
            assert_eq!(judged(nested, document), at_root("const"), "{document}");
        }
        let words = r#"{"enum": ["read-write", "read-only"]}"#;
        assert_eq!(judged(words, "\"read-only\""), no_violations());
        assert_eq!(judged(words, "\"writable\""), at_root("enum"));
    }

    #[test]
    fn pattern_is_an_unanchored_unicode_search_over_strings_only() {
        assert_eq!(judged(r#"{"pattern": "b"}"#, "\"abc\""), no_violations());
        assert_eq!(judged(r#"{"pattern": "b"}"#, "\"xyz\""), at_root("pattern"));
        assert_eq!(judged(r#"{"pattern": "b"}"#, "5"), no_violations());
        let no_space = r#"{"pattern": "^[^.\\s]+$"}"#;
        assert_eq!(judged(no_space, "\"a\u{2003}b\""), at_root("pattern"));
        assert_eq!(judged(no_space, "\"ab\""), no_violations());
    }

    #[test]
    fn min_length_counts_characters() {
        let schema = r#"{"minLength": 2}"#;
        assert_eq!(judged(schema, "\"é\""), at_root("minLength"));
        assert_eq!(judged(schema, "\"éé\""), no_violations());
        assert_eq!(judged(schema, "1"), no_violations());
    }

    #[test]
    fn minimum_compares_numbers_by_value() {
        let schema = r#"{"minimum": 1}"#;
        for document in ["1", "1.0", "1.5", "\"0\""] {
            assert_eq!(judged(schema, document), no_violations(), "{document}");
        }
        for document in ["0", "0.5", "-9223372036854775808"] {
            assert_eq!(judged(schema, document), at_root("minimum"), "{document}");
        }
        assert_eq!(judged(r#"{"minimum": 1.5}"#, "1"), at_root("minimum"));
    }

    #[test]
    fn required_reports_once_at_the_object_however_many_members_are_missing() {
        let schema = r#"{"required": ["name", "table", "attributes"]}"#;
        assert_eq!(judged(schema, "{}"), at_root("required"));
        assert_eq!(
            judged(schema, r#"{"name": 1, "table": 2, "attributes": 3}"#),
            no_violations()
        );
        assert_eq!(judged(schema, "[]"), no_violations());
    }

    #[test]
    fn closed_properties_report_at_the_object_that_owns_the_key_set() {
        let schema = r#"{"properties": {"document": {}}, "additionalProperties": false}"#;
        assert_eq!(
            judged(schema, r#"{"columns": {}}"#),
            at_root("additionalProperties")
        );
        assert_eq!(judged(schema, r#"{"document": {}}"#), no_violations());
        assert_eq!(
            judged(r#"{"additionalProperties": false}"#, r#"{"a": 1}"#),
            at_root("additionalProperties")
        );
        assert_eq!(
            judged(r#"{"additionalProperties": false}"#, "[1]"),
            no_violations()
        );
    }

    #[test]
    fn min_items_counts_array_items() {
        let schema = r#"{"minItems": 1}"#;
        assert_eq!(judged(schema, "[]"), at_root("minItems"));
        assert_eq!(judged(schema, "[0]"), no_violations());
        assert_eq!(judged(schema, "{}"), no_violations());
    }

    #[test]
    fn contains_reports_the_bound_that_failed() {
        let flag = r#"{"const": true}"#;
        let plain = format!(r#"{{"contains": {flag}}}"#);
        assert_eq!(judged(&plain, "[false]"), at_root("contains"));
        assert_eq!(judged(&plain, "[false, true]"), no_violations());
        assert_eq!(judged(&plain, "{}"), no_violations());
        let at_least_two = format!(r#"{{"contains": {flag}, "minContains": 2}}"#);
        assert_eq!(judged(&at_least_two, "[true]"), at_root("minContains"));
        assert_eq!(judged(&at_least_two, "[]"), at_root("contains"));
        let at_most_one = format!(r#"{{"contains": {flag}, "minContains": 0, "maxContains": 1}}"#);
        assert_eq!(judged(&at_most_one, "[]"), no_violations());
        assert_eq!(judged(&at_most_one, "[true, false]"), no_violations());
        assert_eq!(judged(&at_most_one, "[true, true]"), at_root("maxContains"));
    }

    #[test]
    fn properties_and_items_report_at_the_member_and_the_index() {
        let schema = r#"{"properties": {"attributes": {"items": {"properties": {"nullable": {"type": "boolean"}}}}}}"#;
        assert_eq!(
            judged(
                schema,
                r#"{"attributes": [{"nullable": true}, {"nullable": "maybe"}]}"#
            ),
            [("attributes/1/nullable".to_owned(), "type")]
        );
        assert_eq!(
            judged(schema, r#"{"attributes": {"nullable": "maybe"}}"#),
            no_violations()
        );
        assert_eq!(judged(schema, r#"[{"attributes": 1}]"#), no_violations());
    }

    #[test]
    fn all_of_conditionals_and_references_are_transparent() {
        let schema = r##"{
            "allOf": [{"$ref": "#/$defs/named"}, {"properties": {"name": {"minLength": 3}}}],
            "if": {"required": ["role"]},
            "then": {"required": ["parent"]},
            "else": {"properties": {"name": {"pattern": "^[A-Z]"}}},
            "$defs": {"named": {"required": ["name"]}}
        }"##;
        assert_eq!(
            judged(schema, r#"{"name": "ab"}"#),
            [
                ("name".to_owned(), "minLength"),
                ("name".to_owned(), "pattern")
            ]
        );
        assert_eq!(judged(schema, r#"{"role": "root"}"#), at_root("required"));
        assert_eq!(
            judged(schema, r#"{"role": "root", "parent": "x", "name": "abc"}"#),
            no_violations()
        );
        assert_eq!(judged(r#"{"if": {"const": 1}}"#, "2"), no_violations());
    }

    #[test]
    fn branching_keywords_collapse_to_one_violation_at_their_location() {
        let any = r#"{"properties": {"v": {"anyOf": [{"required": ["a"]}, {"required": ["b"]}]}}}"#;
        assert_eq!(judged(any, r#"{"v": {}}"#), [("v".to_owned(), "anyOf")]);
        assert_eq!(judged(any, r#"{"v": {"b": 1}}"#), no_violations());
        let one = r#"{"oneOf": [{"required": ["entity"]}, {"required": ["entities"]}]}"#;
        assert_eq!(judged(one, "{}"), at_root("oneOf"));
        assert_eq!(
            judged(one, r#"{"entity": 1, "entities": 2}"#),
            at_root("oneOf")
        );
        assert_eq!(judged(one, r#"{"entity": 1}"#), no_violations());
        let not = r#"{"not": {"const": "json"}}"#;
        assert_eq!(judged(not, "\"json\""), at_root("not"));
        assert_eq!(judged(not, "\"int64\""), no_violations());
    }

    #[test]
    fn the_whole_document_is_judged_without_stopping_at_the_first_violation() {
        let schema = r#"{
            "type": "object",
            "properties": {"a": {"type": "string"}, "b": {"items": {"minimum": 0}}},
            "required": ["c"]
        }"#;
        assert_eq!(
            judged(schema, r#"{"b": [-1, 0, -2], "a": 1}"#),
            [
                (String::new(), "required"),
                ("a".to_owned(), "type"),
                ("b/0".to_owned(), "minimum"),
                ("b/2".to_owned(), "minimum"),
            ]
        );
    }
}
