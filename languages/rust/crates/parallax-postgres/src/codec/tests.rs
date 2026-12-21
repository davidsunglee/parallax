use bytes::BytesMut;
use parallax_core::{Bind, Value};
use tokio_postgres::types::{ToSql, Type};

use super::{Parameter, driver_sql};

#[test]
fn placeholders_are_numbered_in_order() {
    assert_eq!(
        driver_sql("select * from t where a = ? and b in (?, ?)"),
        "select * from t where a = $1 and b in ($2, $3)"
    );
}

#[test]
fn quoted_text_keeps_its_question_marks() {
    assert_eq!(
        driver_sql(r#"select '?', "a?", 'it''s ?', ? from t"#),
        r#"select '?', "a?", 'it''s ?', $1 from t"#
    );
}

#[test]
fn a_statement_without_placeholders_is_unchanged() {
    assert_eq!(driver_sql("select 1"), "select 1");
}

#[test]
fn a_refused_bind_reads_as_the_driver_s_own_refusal() {
    let bind = Bind::Scalar(Value::Int32(1));
    let mut encoded = BytesMut::new();
    let refused = Parameter::of(&bind).to_sql_checked(&Type::INT8, &mut encoded);
    let driver_s = 1_i32.to_sql_checked(&Type::INT8, &mut encoded);
    assert_eq!(
        refused.err().unwrap().to_string(),
        driver_s.err().unwrap().to_string()
    );
}
