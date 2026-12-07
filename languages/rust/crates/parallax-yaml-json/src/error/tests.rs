use super::*;

#[test]
fn display_names_the_format_and_the_position_when_both_coordinates_are_known() {
    let positioned = SyntaxError::new(
        Format::Yaml,
        Some(Position { line: 4, column: 5 }),
        "key \"table\" is repeated".to_owned(),
        None,
    );
    assert_eq!(
        positioned.to_string(),
        "yaml syntax error at line 4, column 5: key \"table\" is repeated"
    );
    let unpositioned = SyntaxError::new(Format::Json, None, "broken".to_owned(), None);
    assert_eq!(unpositioned.to_string(), "json syntax error: broken");
    assert_eq!((unpositioned.line(), unpositioned.column()), (None, None));
    assert!(unpositioned.source().is_none());
}

#[test]
fn a_position_beyond_u32_is_reported_as_absent() {
    let error = SyntaxError::new(
        Format::Yaml,
        Some(Position {
            line: usize::MAX,
            column: 1,
        }),
        "far".to_owned(),
        None,
    );
    assert_eq!((error.line(), error.column()), (None, Some(1)));
}
