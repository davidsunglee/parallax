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
