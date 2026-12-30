use parallax_core::{
    DatabaseError, DatabaseErrorKind, NativeErrorCode, NativeFailure, NeutralType,
};
use parallax_postgres::DIALECT;

#[test]
fn the_adapter_declares_postgres_without_a_connection() {
    assert_eq!(DIALECT.name(), "postgres");
    assert_eq!(DIALECT.native_error_code(), NativeErrorCode::Sqlstate);
}

#[test]
fn quoting_leaves_simple_unreserved_identifiers_bare() {
    let spelled: Vec<_> = ["price", "line_item2", "position"]
        .into_iter()
        .map(|identifier| DIALECT.quote(identifier).into_owned())
        .collect();
    assert_eq!(spelled, ["price", "line_item2", "position"]);
}

#[test]
fn quoting_delimits_reserved_and_non_simple_identifiers() {
    let spelled: Vec<_> = ["order", "user", "Price", "line item", "2nd", "say\"hi", ""]
        .into_iter()
        .map(|identifier| DIALECT.quote(identifier).into_owned())
        .collect();
    assert_eq!(
        spelled,
        [
            "\"order\"",
            "\"user\"",
            "\"Price\"",
            "\"line item\"",
            "\"2nd\"",
            "\"say\"\"hi\"",
            "\"\""
        ]
    );
}

fn failure(code: &str) -> NativeFailure<'_> {
    NativeFailure {
        code: Some(code),
        message: "refused",
        constraint: None,
        schema: None,
        table: None,
    }
}

#[test]
fn sqlstates_classify_into_neutral_categories() {
    let classified: Vec<_> = [
        "23505", "23514", "23P01", "23503", "40P01", "40001", "55P03", "42P01",
    ]
    .into_iter()
    .map(|code| DatabaseError::classify(&DIALECT, failure(code)).kind())
    .collect();
    assert_eq!(
        classified,
        [
            Some(DatabaseErrorKind::UniqueViolation),
            Some(DatabaseErrorKind::ConstraintViolation),
            Some(DatabaseErrorKind::ConstraintViolation),
            None,
            Some(DatabaseErrorKind::Deadlock),
            Some(DatabaseErrorKind::Deadlock),
            Some(DatabaseErrorKind::LockWaitTimeout),
            None,
        ]
    );
}

#[test]
fn a_failure_without_a_code_has_no_category() {
    let error = DatabaseError::classify(
        &DIALECT,
        NativeFailure {
            code: None,
            ..failure("")
        },
    );
    assert_eq!(
        (error.kind(), error.native_code(), error.to_string()),
        (None, None, "database statement failed: refused".to_owned())
    );
}

#[test]
fn a_unique_violation_names_its_index_and_table() {
    let error = DatabaseError::classify(
        &DIALECT,
        NativeFailure {
            constraint: Some("item_sku_key"),
            schema: Some("public"),
            table: Some("item"),
            ..failure("23505")
        },
    );
    let table = error
        .constraint_table()
        .map(|table| (table.schema(), table.name()));
    assert_eq!(
        (
            error.native_code(),
            error.message(),
            error.constraint(),
            error.violated_index(),
            table
        ),
        (
            Some("23505"),
            "refused",
            Some("item_sku_key"),
            Some("item_sku_key"),
            Some(("public", "item"))
        )
    );
}

#[test]
fn only_a_unique_violation_names_a_violated_index() {
    let error = DatabaseError::classify(
        &DIALECT,
        NativeFailure {
            constraint: Some("item_price_check"),
            ..failure("23514")
        },
    );
    assert_eq!(
        (error.constraint(), error.violated_index()),
        (Some("item_price_check"), None)
    );
}

#[test]
fn empty_or_partial_identifiers_are_absent() {
    let error = DatabaseError::classify(
        &DIALECT,
        NativeFailure {
            constraint: Some(""),
            schema: None,
            table: Some("item"),
            ..failure("23505")
        },
    );
    assert_eq!(
        (
            error.constraint(),
            error.violated_index(),
            error.constraint_table()
        ),
        (None, None, None)
    );
}

#[test]
fn the_error_reads_as_its_code_and_message() {
    assert_eq!(
        DatabaseError::classify(&DIALECT, failure("23505")).to_string(),
        "database statement failed [23505]: refused"
    );
}

#[test]
fn an_array_parameter_casts_to_the_array_of_its_element_s_unmodified_type() {
    let spelled: Vec<_> = [
        NeutralType::Boolean,
        NeutralType::Int32,
        NeutralType::Int64,
        NeutralType::Float32,
        NeutralType::Float64,
        NeutralType::numeric(18, 2).unwrap(),
        NeutralType::String,
        NeutralType::Bytes,
        NeutralType::Date,
        NeutralType::Time,
        NeutralType::Timestamp,
        NeutralType::Uuid,
    ]
    .into_iter()
    .map(|element| DIALECT.array_parameter(element))
    .collect();
    assert_eq!(
        spelled,
        [
            "cast(? as boolean[])",
            "cast(? as int[])",
            "cast(? as bigint[])",
            "cast(? as real[])",
            "cast(? as double precision[])",
            "cast(? as decimal[])",
            "cast(? as text[])",
            "cast(? as bytea[])",
            "cast(? as date[])",
            "cast(? as time[])",
            "cast(? as timestamptz[])",
            "cast(? as uuid[])",
        ]
    );
}
