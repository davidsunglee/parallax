use parallax_core::{Bind, Value};
use tokio_postgres::types::{ToSql, Type};

use super::super::tests::{client_answered, failure, prepared, ready};
use super::{Pipelined, Schedule, pipelined};
use crate::codec::Parameter;

#[tokio::test]
async fn only_a_refused_bind_proves_its_statement_was_never_sent() {
    let failed = [failure("ERROR", "ERROR"), ready()].concat();
    let client = client_answered([prepared(&Type::INT8), failed]).await;
    let statement = client.prepare("scripted").await.unwrap();
    let (fitting, unfitting) = (Bind::Scalar(Value::Int64(1)), Bind::Scalar(Value::Int32(1)));
    let (fitting, unfitting) = (Parameter::of(&fitting), Parameter::of(&unfitting));
    let binds: [&[&(dyn ToSql + Sync)]; 3] = [&[&unfitting], &[], &[&fitting]];
    let positions = pipelined(
        Schedule::Independent,
        binds.map(|binds| client.execute(&statement, binds)),
    )
    .await;
    assert!(
        matches!(
            &positions[..],
            [
                Some(Pipelined::FailedAtStart(_)),
                Some(Pipelined::Answered(Err(miscounted))),
                Some(Pipelined::Answered(Err(refused))),
            ] if miscounted.as_db_error().is_none() && refused.as_db_error().is_some()
        ),
        "a bind of another type, then no bind, then the server's own refusal"
    );
}

#[tokio::test]
async fn an_ordered_pipeline_starts_nothing_behind_a_refused_bind() {
    let failed = [failure("ERROR", "ERROR"), ready()].concat();
    let client = client_answered([prepared(&Type::INT8), failed]).await;
    let statement = client.prepare("scripted").await.unwrap();
    let (fitting, unfitting) = (Bind::Scalar(Value::Int64(1)), Bind::Scalar(Value::Int32(1)));
    let (fitting, unfitting) = (Parameter::of(&fitting), Parameter::of(&unfitting));
    let binds: [&[&(dyn ToSql + Sync)]; 3] = [&[&fitting], &[&unfitting], &[&fitting]];
    let executing = binds.map(|binds| client.execute(&statement, binds));
    let positions = pipelined(Schedule::Ordered, executing).await;
    assert!(
        matches!(
            &positions[..],
            [
                Some(Pipelined::Answered(Err(refused))),
                Some(Pipelined::FailedAtStart(_)),
                None,
            ] if refused.as_db_error().is_some()
        ),
        "the first is settled though the second stops the third"
    );
}

#[tokio::test]
async fn an_ordered_pipeline_starts_nothing_behind_a_session_it_finds_closed() {
    let client = client_answered([prepared(&Type::INT8)]).await;
    let statement = client.prepare("scripted").await.unwrap();
    let ending = client.batch_execute("select 1").await.unwrap_err();
    assert!(ending.is_closed(), "{ending:?}");
    let bind = Bind::Scalar(Value::Int64(1));
    let bind = Parameter::of(&bind);
    let binds: [&[&(dyn ToSql + Sync)]; 2] = [&[&bind], &[&bind]];
    let executing = binds.map(|binds| client.execute(&statement, binds));
    let positions = pipelined(Schedule::Ordered, executing).await;
    assert!(matches!(
        &positions[..],
        [Some(Pipelined::Answered(Err(closed))), None] if closed.is_closed()
    ));
}
