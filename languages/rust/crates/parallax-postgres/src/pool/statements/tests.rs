use parallax_core::{Bind, Value};
use tokio_postgres::types::{ToSql, Type};

use super::super::tests::{client_answered, failure, message, ready};
use super::{Pipelined, pipelined};
use crate::codec::Parameter;

/// The server's answer to a preparation of a statement with one `parameter`.
fn prepared(parameter: &Type) -> Vec<u8> {
    let described = [&1_u16.to_be_bytes()[..], &parameter.oid().to_be_bytes()].concat();
    [
        message(b'1', &[]),
        message(b't', &described),
        message(b'n', &[]),
        ready(),
    ]
    .concat()
}

#[tokio::test]
async fn only_a_refused_bind_proves_its_statement_was_never_sent() {
    let failed = [failure("ERROR", "ERROR"), ready()].concat();
    let client = client_answered([prepared(&Type::INT8), failed]).await;
    let statement = client.prepare("scripted").await.unwrap();
    let (fitting, unfitting) = (Bind::Scalar(Value::Int64(1)), Bind::Scalar(Value::Int32(1)));
    let (fitting, unfitting) = (Parameter::of(&fitting), Parameter::of(&unfitting));
    let binds: [&[&(dyn ToSql + Sync)]; 3] = [&[&unfitting], &[], &[&fitting]];
    let positions = pipelined(binds.map(|binds| client.execute(&statement, binds))).await;
    assert!(
        matches!(
            &positions[..],
            [
                Pipelined::FailedAtStart(_),
                Pipelined::Answered(Err(miscounted)),
                Pipelined::Answered(Err(refused)),
            ] if miscounted.as_db_error().is_none() && refused.as_db_error().is_some()
        ),
        "a bind of another type, then no bind, then the server's own refusal"
    );
}
