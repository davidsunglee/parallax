//! The binding document as a deserializer reads it, and the walk that judges
//! its shape and normalizes it into a [`Binding`].

use std::collections::BTreeMap;

use super::{
    Binding, BindingIssue, BindingPhase, BindingRefusal, Location, SequenceOverride, TableOverride,
    empty_identifier, entity_key, namespace_key, path, refused, sequence_key,
};
use crate::dialect::Dialect;
use crate::model::EntityIdentity;

/// The one binding document format version.
const FORMAT_VERSION: i64 = 1;

/// The keys a binding document defines at its top level.
const TOP_LEVEL_KEYS: [&str; 6] = [
    "format_version",
    "backend",
    "default",
    "namespaces",
    "entities",
    "sequences",
];

/// A Database Binding document as read from text, whose shape is not yet
/// judged. It deserializes from any serde format behind the `serde` feature;
/// text that is not well-formed is the deserializer's own error, as is a key
/// repeated in one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingDocument(BindingNode);

/// What the walk tells apart in a binding document. Core reads documents
/// through no other Parallax crate, so it keeps this tree beside the general
/// one `parallax_yaml_json` reads. It holds only what a binding spells, and
/// keeps a value of the wrong shape where it sits so the walk reports it at
/// its path.
#[cfg_attr(
    not(feature = "serde"),
    expect(dead_code, reason = "only a deserializer reads a binding document")
)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum BindingNode {
    Object(BTreeMap<String, BindingNode>),
    Text(String),
    /// An integer within 64 bits, which only `format_version` reads.
    Integer(i64),
    /// A null, a boolean, a fraction, a wider integer or a list.
    Other,
}

impl BindingDocument {
    /// The binding the document spells for `backend`, whose locations each
    /// carry the one key `component`.
    ///
    /// # Errors
    ///
    /// [`BindingRefusal`] in the [`BindingPhase::Definition`] phase with every
    /// issue of the document's shape, keys and identifiers, in path order.
    /// When `format_version` or `backend` is unreadable, it holds only those
    /// issues and the unknown top-level keys.
    pub fn into_binding(
        self,
        backend: &'static Dialect,
        component: &'static str,
    ) -> Result<Binding, BindingRefusal> {
        let mut walk = Walk {
            component,
            issues: Vec::new(),
        };
        let binding = walk.binding(self.0, backend);
        refused(BindingPhase::Definition, walk.issues)?;
        Ok(Binding {
            defined: true,
            ..binding
        })
    }
}

/// One document's walk: the location key it reads and the issues found.
struct Walk {
    component: &'static str,
    issues: Vec<BindingIssue>,
}

impl Walk {
    fn issue(&mut self, code: &'static str, at: Vec<String>) {
        self.issues.push(BindingIssue::new(code, at));
    }

    /// The binding `document` spells as far as its shape can be read, which
    /// is a binding only where the walk finds no issue.
    fn binding(&mut self, document: BindingNode, backend: &'static Dialect) -> Binding {
        let unread = Binding::new(backend, self.component, None, [], [], []);
        let BindingNode::Object(mut fields) = document else {
            self.issue("binding-value-invalid", Vec::new());
            return unread;
        };
        self.unknown_fields(&fields, &TOP_LEVEL_KEYS, &[]);
        if !self.envelope(&fields, backend) {
            return unread;
        }
        let default = fields
            .remove("default")
            .and_then(|node| self.location(node, path(&["default"])));
        let namespaces = self.section(
            fields.remove("namespaces"),
            "namespaces",
            |walk, key, node, at| {
                walk.issues.extend(namespace_key(&key));
                walk.location(node, at).map(|location| (key, location))
            },
        );
        let entities = self.section(
            fields.remove("entities"),
            "entities",
            |walk, key, node, at| {
                let identity = parsed(&key);
                walk.issues.extend(entity_key(&identity));
                walk.entry(node, at, "table")
                    .map(|(location, table)| (identity, TableOverride::new(location, table)))
            },
        );
        let sequences = self.section(
            fields.remove("sequences"),
            "sequences",
            |walk, key, node, at| {
                walk.issues.extend(sequence_key(&key));
                walk.entry(node, at, "sequence")
                    .map(|(location, sequence)| (key, SequenceOverride::new(location, sequence)))
            },
        );
        Binding::new(
            backend,
            self.component,
            default,
            namespaces,
            entities,
            sequences,
        )
    }

    /// Whether `format_version` and `backend` let the sections be read.
    fn envelope(&mut self, fields: &BTreeMap<String, BindingNode>, backend: &Dialect) -> bool {
        let version = match fields.get("format_version") {
            None => Some("binding-field-missing"),
            Some(BindingNode::Integer(FORMAT_VERSION)) => None,
            Some(_) => Some("binding-version-unsupported"),
        };
        let named = match fields.get("backend") {
            None => Some("binding-field-missing"),
            Some(BindingNode::Text(name)) if name == backend.name() => None,
            Some(_) => Some("binding-backend-mismatch"),
        };
        let issues: Vec<BindingIssue> = [(version, "format_version"), (named, "backend")]
            .into_iter()
            .filter_map(|(code, key)| code.map(|code| BindingIssue::new(code, path(&[key]))))
            .collect();
        let readable = issues.is_empty();
        self.issues.extend(issues);
        readable
    }

    /// The entries `entry` reads out of the section `key`, which an omitted
    /// section has none of.
    fn section<T>(
        &mut self,
        section: Option<BindingNode>,
        key: &str,
        mut entry: impl FnMut(&mut Self, String, BindingNode, Vec<String>) -> Option<T>,
    ) -> Vec<T> {
        match section {
            None => Vec::new(),
            Some(BindingNode::Object(entries)) => entries
                .into_iter()
                .filter_map(|(name, node)| {
                    let at = path(&[key, &name]);
                    entry(self, name, node, at)
                })
                .collect(),
            Some(_) => {
                self.issue("binding-value-invalid", path(&[key]));
                Vec::new()
            }
        }
    }

    /// The location `node` spells at `at`: an object of its one component.
    fn location(&mut self, node: BindingNode, at: Vec<String>) -> Option<Location> {
        let mut fields = self.object(node, &at)?;
        let component = self.component;
        self.unknown_fields(&fields, &[component], &at);
        match fields.remove(component) {
            None => {
                self.issue("binding-field-missing", [at, path(&[component])].concat());
                None
            }
            Some(node) => self.located(node, &at),
        }
    }

    /// The location and the name an owner's or an allocator's override
    /// spells at `at`, either of which it may leave out. `name_key` is the
    /// key of its name.
    fn entry(
        &mut self,
        node: BindingNode,
        at: Vec<String>,
        name_key: &'static str,
    ) -> Option<(Option<Location>, Option<String>)> {
        let mut fields = self.object(node, &at)?;
        let component = self.component;
        self.unknown_fields(&fields, &[component, name_key], &at);
        let location = fields.remove(component).map(|node| self.located(node, &at));
        let name = fields
            .remove(name_key)
            .map(|node| self.identifier(node, [at, path(&[name_key])].concat()));
        match (location, name) {
            (Some(None), _) | (_, Some(None)) => None,
            (location, name) => Some((location.flatten(), name.flatten())),
        }
    }

    /// The location whose one component `node` spells, beneath `at`.
    fn located(&mut self, node: BindingNode, at: &[String]) -> Option<Location> {
        let component = [at, path(&[self.component]).as_slice()].concat();
        self.identifier(node, component)
            .map(|component| Location::new(vec![component]))
    }

    fn identifier(&mut self, node: BindingNode, at: Vec<String>) -> Option<String> {
        let BindingNode::Text(text) = node else {
            self.issue("binding-value-invalid", at);
            return None;
        };
        let empty = empty_identifier(&text, at);
        let valid = empty.is_none();
        self.issues.extend(empty);
        valid.then_some(text)
    }

    fn object(
        &mut self,
        node: BindingNode,
        at: &[String],
    ) -> Option<BTreeMap<String, BindingNode>> {
        let BindingNode::Object(fields) = node else {
            self.issue("binding-value-invalid", at.to_vec());
            return None;
        };
        Some(fields)
    }

    fn unknown_fields(
        &mut self,
        fields: &BTreeMap<String, BindingNode>,
        defined: &[&str],
        at: &[String],
    ) {
        let unknown = fields
            .keys()
            .filter(|key| !defined.contains(&key.as_str()))
            .map(|key| {
                BindingIssue::new(
                    "binding-field-unknown",
                    [at, path(&[key]).as_slice()].concat(),
                )
            });
        self.issues.extend(unknown);
    }
}

/// The Entity identity `canonical` spells: its namespace before the last dot,
/// and its name after it. Every key parses, so a malformed one is reported at
/// the spelling it was written in.
fn parsed(canonical: &str) -> EntityIdentity {
    match canonical.rsplit_once('.') {
        Some((namespace, name)) => {
            EntityIdentity::from_strings(Some(namespace.to_owned()), name.to_owned())
        }
        None => EntityIdentity::from_strings(None, canonical.to_owned()),
    }
}

#[cfg(feature = "serde")]
mod serde_impls {
    use std::collections::BTreeMap;
    use std::fmt;

    use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use serde::{Deserialize, Deserializer};

    use super::{BindingDocument, BindingNode};

    impl<'de> Deserialize<'de> for BindingDocument {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            BindingNode::deserialize(deserializer).map(Self)
        }
    }

    /// Asks by `DIGITS`, so `parallax_yaml_json::from_value` hands over an
    /// integer of any size, as `serde_json` does under `arbitrary_precision`.
    impl<'de> Deserialize<'de> for BindingNode {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_newtype_struct(DIGITS, NodeVisitor)
        }
    }

    /// The newtype name `parallax_yaml_json::from_value` hands numbers over
    /// by their digits to, and every other value as it is.
    const DIGITS: &str = "$parallax::private::Digits";

    /// The key a number is named by when it arrives by its digits: a mapping
    /// of this one key to the digits as a string. Every integer within 64 bits
    /// arrives as an integer instead, so a number arriving this way is no
    /// format version. An authored object of that one key and a string reads
    /// as such a number too, as `serde_json`'s own value reads it.
    const NUMBER_TOKEN: &str = "$serde_json::private::Number";

    struct NodeVisitor;

    impl<'de> Visitor<'de> for NodeVisitor {
        type Value = BindingNode;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a binding document value")
        }

        fn visit_newtype_struct<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<BindingNode, D::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_bool<E: de::Error>(self, _: bool) -> Result<BindingNode, E> {
            Ok(BindingNode::Other)
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<BindingNode, E> {
            Ok(BindingNode::Integer(value))
        }

        fn visit_u64<E: de::Error>(self, value: u64) -> Result<BindingNode, E> {
            Ok(integer(i64::try_from(value).ok()))
        }

        fn visit_i128<E: de::Error>(self, value: i128) -> Result<BindingNode, E> {
            Ok(integer(i64::try_from(value).ok()))
        }

        fn visit_u128<E: de::Error>(self, value: u128) -> Result<BindingNode, E> {
            Ok(integer(i64::try_from(value).ok()))
        }

        fn visit_f64<E: de::Error>(self, _: f64) -> Result<BindingNode, E> {
            Ok(BindingNode::Other)
        }

        fn visit_str<E: de::Error>(self, value: &str) -> Result<BindingNode, E> {
            Ok(BindingNode::Text(value.to_owned()))
        }

        fn visit_unit<E: de::Error>(self) -> Result<BindingNode, E> {
            Ok(BindingNode::Other)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<BindingNode, A::Error> {
            while items.next_element::<IgnoredAny>()?.is_some() {}
            Ok(BindingNode::Other)
        }

        fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<BindingNode, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some(key) = entries.next_key::<String>()? {
                if fields.contains_key(&key) {
                    return Err(de::Error::custom(format_args!(
                        "the key {key:?} is repeated in one object"
                    )));
                }
                let value = entries.next_value::<BindingNode>()?;
                fields.insert(key, value);
            }
            if fields.len() == 1 && matches!(fields.get(NUMBER_TOKEN), Some(BindingNode::Text(_))) {
                return Ok(BindingNode::Other);
            }
            Ok(BindingNode::Object(fields))
        }
    }

    fn integer(value: Option<i64>) -> BindingNode {
        value.map_or(BindingNode::Other, BindingNode::Integer)
    }
}
