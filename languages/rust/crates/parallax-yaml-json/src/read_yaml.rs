use std::collections::HashMap;

use saphyr_parser::{Event, Parser, ScalarStyle, ScanError, Span, StrInput, Tag};

use crate::core_schema::{self, IntegerOutOfRange};
use crate::document::MappingBuilder;
use crate::error::Position;
use crate::{Document, Format, SyntaxError};

/// The deepest nesting of collections a document may have, the same bound
/// `serde_json` applies to JSON.
const MAX_DEPTH: usize = 128;

/// The most that alias expansion may add to one document, counted as one unit
/// per node and one per byte of each string and key, which refuses a document
/// whose aliases multiply its size.
const MAX_ALIAS_EXPANSION: usize = 1_000_000;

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
/// than the core schema's, nesting deeper than 128 collections, an alias
/// whose node would nest deeper than that where it is placed, or aliases whose
/// copies together exceed 1 000 000 units, counting one per node and one per
/// byte of each string and key.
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
    extent: Extent,
}

/// What copying a node adds: its size in expansion units and the number of
/// collection levels it nests.
#[derive(Clone, Copy)]
struct Extent {
    size: usize,
    height: usize,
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
            Event::Alias(anchor) => return self.alias(anchor, span, depth),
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
                    extent: extent(&document),
                    document: document.clone(),
                },
            );
        }
        Ok(document)
    }

    /// Copies the anchored node to an alias placed inside collections nested
    /// `depth` deep, refusing the copy before it is made.
    fn alias(&mut self, anchor: usize, span: Span, depth: usize) -> Result<Document, SyntaxError> {
        let anchored = self.anchors.get(&anchor).ok_or_else(|| {
            failure(
                span,
                "an alias may not refer to a node that contains it".to_owned(),
            )
        })?;
        nesting(span, depth + anchored.extent.height)?;
        self.expanded += anchored.extent.size;
        if self.expanded > MAX_ALIAS_EXPANSION {
            return Err(failure(
                span,
                format!(
                    "aliases expand to more than {MAX_ALIAS_EXPANSION} units of nodes and string bytes"
                ),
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

fn extent(document: &Document) -> Extent {
    match document {
        Document::String(text) => Extent {
            size: 1 + text.len(),
            height: 0,
        },
        Document::Sequence(items) => collection(items.iter().map(extent)),
        Document::Mapping(mapping) => collection(mapping.iter().map(|(key, value)| {
            let value = extent(value);
            Extent {
                size: 1 + key.len() + value.size,
                height: value.height,
            }
        })),
        _ => Extent { size: 1, height: 0 },
    }
}

fn collection(children: impl Iterator<Item = Extent>) -> Extent {
    children.fold(Extent { size: 1, height: 1 }, |total, child| Extent {
        size: total.size + child.size,
        height: total.height.max(child.height + 1),
    })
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
    use super::*;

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
