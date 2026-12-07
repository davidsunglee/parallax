use std::collections::HashMap;

use saphyr_parser::{Event, Parser, ScalarStyle, ScanError, Span, StrInput, Tag};

use crate::core_schema::{self, IntegerOutOfRange};
use crate::document::MappingBuilder;
use crate::error::Position;
use crate::{Document, Format, SyntaxError};

/// The deepest nesting of collections a document may have, the same bound
/// `serde_json` applies to JSON.
const MAX_DEPTH: usize = 128;

/// The most nodes that alias expansion may add to one document, which refuses
/// a document whose aliases multiply its size.
const MAX_ALIAS_EXPANSION: usize = 100_000;

const NON_SPECIFIC_TAG: &str = "!";

/// Reads one YAML document under the YAML 1.2 core schema.
///
/// A plain scalar is null, a boolean, an integer or a float in that schema's
/// spellings, and otherwise the string written; any other scalar is a string.
/// An empty stream is [`Document::Null`].
///
/// # Errors
///
/// [`SyntaxError`] for text that is not YAML, more than one document, a key
/// that is not a string, a repeated key, an integer beyond `i64`, a tag other
/// than the core schema's, nesting deeper than 128 collections, or aliases
/// that expand to more than 100 000 nodes.
pub fn parse_yaml(text: &str) -> Result<Document, SyntaxError> {
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
        anchors: HashMap::new(),
        expanded: 0,
    };
    reader.next_event()?;
    let (start, _) = reader.next_event()?;
    if !matches!(start, Event::DocumentStart(_)) {
        return Ok(Document::Null);
    }
    let (event, span) = reader.next_event()?;
    let document = reader.node(event, span, 0)?;
    reader.next_event()?;
    match reader.next_event()? {
        (Event::DocumentStart(_), span) => Err(failure(
            span,
            "a YAML stream must hold one document".to_owned(),
        )),
        _ => Ok(document),
    }
}

struct Reader<'input> {
    parser: Parser<'input, StrInput<'input>>,
    anchors: HashMap<usize, Anchored>,
    expanded: usize,
}

struct Anchored {
    document: Document,
    nodes: usize,
}

impl<'input> Reader<'input> {
    fn next_event(&mut self) -> Result<(Event<'input>, Span), SyntaxError> {
        self.parser
            .next_event()
            .transpose()
            .map_err(scan_failure)?
            .ok_or_else(|| {
                SyntaxError::new(
                    Format::Yaml,
                    None,
                    "the YAML stream ended early".to_owned(),
                    None,
                )
            })
    }

    fn node(
        &mut self,
        event: Event<'input>,
        span: Span,
        depth: usize,
    ) -> Result<Document, SyntaxError> {
        let (document, anchor) = match event {
            Event::Alias(anchor) => return self.alias(anchor, span),
            Event::Scalar(value, style, anchor, tag) => {
                (scalar(&value, style, tag.as_deref(), span)?, anchor)
            }
            Event::SequenceStart(anchor, tag) => {
                collection_tag(tag.as_deref(), "tag:yaml.org,2002:seq", span)?;
                (self.sequence(span, depth + 1)?, anchor)
            }
            Event::MappingStart(anchor, tag) => {
                collection_tag(tag.as_deref(), "tag:yaml.org,2002:map", span)?;
                (self.mapping(span, depth + 1)?, anchor)
            }
            other => return Err(failure(span, format!("unexpected YAML event {other:?}"))),
        };
        if anchor != 0 {
            self.anchors.insert(
                anchor,
                Anchored {
                    nodes: nodes(&document),
                    document: document.clone(),
                },
            );
        }
        Ok(document)
    }

    fn alias(&mut self, anchor: usize, span: Span) -> Result<Document, SyntaxError> {
        let anchored = self.anchors.get(&anchor).ok_or_else(|| {
            failure(
                span,
                "an alias may not refer to a node that contains it".to_owned(),
            )
        })?;
        self.expanded += anchored.nodes;
        if self.expanded > MAX_ALIAS_EXPANSION {
            return Err(failure(
                span,
                format!("aliases expand to more than {MAX_ALIAS_EXPANSION} nodes"),
            ));
        }
        Ok(anchored.document.clone())
    }

    fn sequence(&mut self, start: Span, depth: usize) -> Result<Document, SyntaxError> {
        nesting(start, depth)?;
        let mut items = Vec::new();
        loop {
            match self.next_event()? {
                (Event::SequenceEnd, _) => return Ok(Document::Sequence(items)),
                (event, span) => items.push(self.node(event, span, depth)?),
            }
        }
    }

    fn mapping(&mut self, start: Span, depth: usize) -> Result<Document, SyntaxError> {
        nesting(start, depth)?;
        let mut builder = MappingBuilder::default();
        loop {
            let (event, key_span) = match self.next_event()? {
                (Event::MappingEnd, _) => return Ok(Document::Mapping(builder.build())),
                key => key,
            };
            let Document::String(key) = self.node(event, key_span, depth)? else {
                return Err(failure(
                    key_span,
                    "a mapping key must be a string".to_owned(),
                ));
            };
            builder.insert_with(
                key,
                || {
                    let (event, span) = self.next_event()?;
                    self.node(event, span, depth)
                },
                |repeated| failure(key_span, repeated.to_string()),
            )?;
        }
    }
}

fn scalar(
    value: &str,
    style: ScalarStyle,
    tag: Option<&Tag>,
    span: Span,
) -> Result<Document, SyntaxError> {
    let out_of_range =
        |IntegerOutOfRange| failure(span, format!("integer {value} does not fit in 64 bits"));
    let tagged = |resolved: Option<Document>, name: &str| {
        resolved.ok_or_else(|| failure(span, format!("{value:?} is not a core-schema {name}")))
    };
    match tag.map(full_name).as_deref() {
        None if style == ScalarStyle::Plain => {
            core_schema::resolve_plain(value).map_err(out_of_range)
        }
        None | Some(NON_SPECIFIC_TAG | "tag:yaml.org,2002:str") => {
            Ok(Document::String(value.to_owned()))
        }
        Some("tag:yaml.org,2002:null") => tagged(core_schema::null(value), "null"),
        Some("tag:yaml.org,2002:bool") => tagged(core_schema::boolean(value), "bool"),
        Some("tag:yaml.org,2002:int") => tagged(
            core_schema::integer(value)
                .transpose()
                .map_err(out_of_range)?,
            "int",
        ),
        Some("tag:yaml.org,2002:float") => tagged(core_schema::float(value), "float"),
        Some(other) => Err(unknown_tag(other, span)),
    }
}

fn collection_tag(tag: Option<&Tag>, core_name: &str, span: Span) -> Result<(), SyntaxError> {
    match tag.map(full_name).as_deref() {
        None | Some(NON_SPECIFIC_TAG) => Ok(()),
        Some(name) if name == core_name => Ok(()),
        Some(other) => Err(unknown_tag(other, span)),
    }
}

/// The tag as written in full, the same for a shorthand and a verbatim tag.
fn full_name(tag: &Tag) -> String {
    format!("{}{}", tag.handle, tag.suffix)
}

fn unknown_tag(name: &str, span: Span) -> SyntaxError {
    failure(
        span,
        format!("tag {name} is not a core-schema tag for this node"),
    )
}

fn nesting(span: Span, depth: usize) -> Result<(), SyntaxError> {
    if depth > MAX_DEPTH {
        return Err(failure(
            span,
            format!("collections nest deeper than {MAX_DEPTH} levels"),
        ));
    }
    Ok(())
}

fn nodes(document: &Document) -> usize {
    1 + match document {
        Document::Sequence(items) => items.iter().map(nodes).sum(),
        Document::Mapping(mapping) => mapping.iter().map(|(_, value)| 1 + nodes(value)).sum(),
        _ => 0,
    }
}

fn failure(span: Span, message: String) -> SyntaxError {
    SyntaxError::new(Format::Yaml, Some(position(&span.start)), message, None)
}

fn scan_failure(error: ScanError) -> SyntaxError {
    SyntaxError::new(
        Format::Yaml,
        Some(position(error.marker())),
        error.info().to_owned(),
        Some(Box::new(error)),
    )
}

fn position(marker: &saphyr_parser::Marker) -> Position {
    Position {
        line: marker.line(),
        column: marker.col() + 1,
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::Mapping;

    fn mapping(entries: Vec<(&str, Document)>) -> Document {
        Document::Mapping(
            Mapping::from_entries(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value)),
            )
            .unwrap(),
        )
    }

    fn string(text: &str) -> Document {
        Document::String(text.to_owned())
    }

    fn refused(text: &str) -> SyntaxError {
        parse_yaml(text).unwrap_err()
    }

    fn coordinates(error: &SyntaxError) -> (Option<u32>, Option<u32>) {
        (error.line(), error.column())
    }

    #[test]
    fn plain_scalars_take_core_types_and_every_other_style_is_a_string() {
        let text = "\
plain: [null, ~, true, 0o17, 0x1f, 017, 1.5, .inf, yes, 2024-01-01, '']
quoted: ['1', \"true\", 'null']
literal: |
  010
folded: >
  true
empty:
";
        let expected = mapping(vec![
            (
                "plain",
                Document::Sequence(vec![
                    Document::Null,
                    Document::Null,
                    Document::Bool(true),
                    Document::Integer(15),
                    Document::Integer(31),
                    Document::Integer(17),
                    Document::Float(1.5),
                    Document::Float(f64::INFINITY),
                    string("yes"),
                    string("2024-01-01"),
                    string(""),
                ]),
            ),
            (
                "quoted",
                Document::Sequence(vec![string("1"), string("true"), string("null")]),
            ),
            ("literal", string("010\n")),
            ("folded", string("true\n")),
            ("empty", Document::Null),
        ]);
        assert_eq!(parse_yaml(text).unwrap(), expected);
    }

    #[test]
    fn mappings_keep_the_order_written() {
        let nested = mapping(vec![
            ("z", Document::Integer(1)),
            ("y", Document::Integer(2)),
        ]);
        let written = parse_yaml("b: 1\na: 2\nc: {z: 1, y: 2}\n").unwrap();
        assert_eq!(
            written,
            mapping(vec![
                ("b", Document::Integer(1)),
                ("a", Document::Integer(2)),
                ("c", nested.clone()),
            ])
        );
        assert_ne!(
            written,
            mapping(vec![
                ("a", Document::Integer(2)),
                ("b", Document::Integer(1)),
                ("c", nested),
            ])
        );
    }

    #[test]
    fn a_stream_without_a_document_is_null() {
        for text in ["", "# only a comment\n", "---\n", "--- ~\n..."] {
            assert_eq!(parse_yaml(text).unwrap(), Document::Null, "{text:?}");
        }
    }

    #[test]
    fn a_second_document_is_refused_at_its_start() {
        let error = refused("a: 1\n---\nb: 2\n");
        assert_eq!(error.format(), Format::Yaml);
        assert_eq!(coordinates(&error), (Some(2), Some(1)));
        assert!(error.message().contains("one document"));
    }

    #[test]
    fn a_repeated_key_is_refused_at_the_repeated_key() {
        let error = refused("entity:\n  name: Order\n  table: orders\n  table: order\n");
        assert_eq!(coordinates(&error), (Some(4), Some(3)));
        assert_eq!(error.message(), "key \"table\" is repeated");
        assert!(error.source().is_none());
    }

    #[test]
    fn a_key_that_is_not_a_string_scalar_is_refused() {
        for (text, line, column) in [
            ("1: a\n", 1, 1),
            ("a: 1\ntrue: b\n", 2, 1),
            ("~: a\n", 1, 1),
            ("? [a]\n: b\n", 1, 3),
            ("{1.5: a}", 1, 2),
        ] {
            let error = refused(text);
            assert_eq!(coordinates(&error), (Some(line), Some(column)), "{text:?}");
            assert_eq!(error.message(), "a mapping key must be a string");
        }
        assert_eq!(
            parse_yaml("'1': a\n!!str 2: b\n").unwrap(),
            mapping(vec![("1", string("a")), ("2", string("b"))])
        );
    }

    #[test]
    fn aliases_resolve_to_a_copy_of_the_anchored_node() {
        let document =
            parse_yaml("a: &shared {x: [1, 2]}\nb: *shared\nc: &s text\nd: *s\n").unwrap();
        let shared = mapping(vec![(
            "x",
            Document::Sequence(vec![Document::Integer(1), Document::Integer(2)]),
        )]);
        assert_eq!(
            document,
            mapping(vec![
                ("a", shared.clone()),
                ("b", shared),
                ("c", string("text")),
                ("d", string("text")),
            ])
        );
    }

    #[test]
    fn an_alias_inside_its_own_anchor_is_refused() {
        let error = refused("&a [*a]");
        assert_eq!(coordinates(&error), (Some(1), Some(5)));
        assert!(error.message().contains("contains it"));
    }

    #[test]
    fn aliases_that_multiply_the_document_beyond_the_bound_are_refused() {
        let level = |level: usize| {
            let aliases = vec![format!("*l{}", level - 1); 10].join(", ");
            format!("l{level}: &l{level} [{aliases}]\n")
        };
        let levels = (1..=6).map(level).collect::<String>();
        let error = refused(&format!("l0: &l0 [a, b, c, d, e, f, g, h, i, j]\n{levels}"));
        assert!(error.message().contains("100000 nodes"), "{error}");
        assert_eq!(error.line(), Some(5));
    }

    #[test]
    fn a_scanner_failure_keeps_the_parser_cause_and_its_position() {
        let error = refused("entity:\n  attributes: [\n");
        assert_eq!(error.format(), Format::Yaml);
        assert!(error.line().is_some() && error.column().is_some());
        let cause = error.source().unwrap();
        assert!(cause.to_string().contains(error.message()));
        assert!(refused("a: *missing\n").source().is_some());
    }

    #[test]
    fn core_tags_set_the_type_and_the_non_specific_tag_makes_a_string() {
        let text = "\
- !!str 1
- !!int '5'
- !!float 1
- !!bool \"true\"
- !!null ''
- ! 12
- !<tag:yaml.org,2002:int> 7
- !!seq [1]
- !!map {a: 1}
- ! [2]
- ! {}
";
        assert_eq!(
            parse_yaml(text).unwrap(),
            Document::Sequence(vec![
                string("1"),
                Document::Integer(5),
                Document::Float(1.0),
                Document::Bool(true),
                Document::Null,
                string("12"),
                Document::Integer(7),
                Document::Sequence(vec![Document::Integer(1)]),
                mapping(vec![("a", Document::Integer(1))]),
                Document::Sequence(vec![Document::Integer(2)]),
                mapping(vec![]),
            ])
        );
    }

    #[test]
    fn a_tag_that_does_not_fit_its_node_is_refused() {
        for (text, message) in [
            ("!!int x", "\"x\" is not a core-schema int"),
            ("!!float x", "\"x\" is not a core-schema float"),
            ("!!bool yes", "\"yes\" is not a core-schema bool"),
            ("!!null x", "\"x\" is not a core-schema null"),
            (
                "!local x",
                "tag !local is not a core-schema tag for this node",
            ),
            (
                "!!binary aGk=",
                "tag tag:yaml.org,2002:binary is not a core-schema tag for this node",
            ),
            (
                "!!seq x",
                "tag tag:yaml.org,2002:seq is not a core-schema tag for this node",
            ),
            (
                "!!map [1]",
                "tag tag:yaml.org,2002:map is not a core-schema tag for this node",
            ),
            (
                "!!str {}",
                "tag tag:yaml.org,2002:str is not a core-schema tag for this node",
            ),
        ] {
            let error = refused(text);
            assert_eq!(error.message(), message, "{text:?}");
            assert_eq!(coordinates(&error), (Some(1), Some(1)));
        }
    }

    #[test]
    fn an_integer_beyond_i64_is_a_syntax_error_whether_plain_or_tagged() {
        for text in ["a: 9223372036854775808\n", "a: !!int 0x10000000000000000\n"] {
            let error = refused(text);
            assert!(
                error.message().contains("does not fit in 64 bits"),
                "{error}"
            );
            assert_eq!(coordinates(&error), (Some(1), Some(4)));
        }
    }

    #[test]
    fn nesting_is_bounded_at_the_json_reader_depth() {
        let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(parse_yaml(&nested(MAX_DEPTH)).is_ok());
        let error = refused(&nested(MAX_DEPTH + 1));
        assert!(error.message().contains("deeper than 128"));
        let maps = format!(
            "{}{}",
            "{a: ".repeat(MAX_DEPTH + 1),
            "}".repeat(MAX_DEPTH + 1)
        );
        assert!(refused(&maps).message().contains("deeper than 128"));
    }

    #[test]
    fn reading_past_the_stream_end_is_a_syntax_error() {
        let mut reader = Reader {
            parser: Parser::new_from_str(""),
            anchors: HashMap::new(),
            expanded: 0,
        };
        reader.next_event().unwrap();
        reader.next_event().unwrap();
        assert_eq!(reader.next_event().unwrap_err().line(), None);
    }

    #[test]
    fn an_event_that_cannot_start_a_node_is_a_syntax_error() {
        let mut reader = Reader {
            parser: Parser::new_from_str(""),
            anchors: HashMap::new(),
            expanded: 0,
        };
        let error = reader
            .node(Event::StreamEnd, Span::default(), 0)
            .unwrap_err();
        assert!(error.message().contains("StreamEnd"));
    }
}
