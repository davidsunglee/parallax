use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use super::{ModelSelection, Runtime, ServingModel, ordinal_counts};
use crate::database_binding::{Binding, Location};
use crate::dialect::Dialect;
use crate::error::Error;
use crate::form_model;
use crate::model::{AttributeDeclaration, EntityDeclaration, EntityIdentity, PrimaryKeyGeneration};
use crate::port::{
    AcquisitionError, AcquisitionReason, CellError, DatabaseAdapter, DatabasePort, NativeCell,
    PortError, PortFuture, ResultSet, ResultSetRow,
};
use crate::temporal_read::TemporalBound;
use crate::value::{NeutralType, Value};

struct Returned(Vec<Row>);

struct Row(Vec<Value>);

impl ResultSet for Returned {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, index: usize) -> &dyn ResultSetRow {
        &self.0[index]
    }
}

impl ResultSetRow for Row {
    fn width(&self) -> usize {
        self.0.len()
    }

    fn value(&self, column: usize, neutral_type: NeutralType) -> Result<Value, CellError> {
        match (self.0.get(column), neutral_type) {
            (Some(cell @ Value::Int64(_)), NeutralType::Int64) => Ok(cell.clone()),
            _ => Err(CellError::new(column, neutral_type, "not a bigint")),
        }
    }

    fn temporal_bound(&self, column: usize) -> Result<Option<TemporalBound>, CellError> {
        Err(CellError::new(
            column,
            NeutralType::Timestamp,
            "not a bigint",
        ))
    }

    fn json(&self, _: usize) -> Result<Option<&str>, CellError> {
        Ok(None)
    }

    fn native(&self, _: usize) -> Option<NativeCell> {
        None
    }
}

fn returned(ordinals: impl IntoIterator<Item = Value>) -> Returned {
    Returned(
        ordinals
            .into_iter()
            .map(|ordinal| Row(vec![ordinal]))
            .collect(),
    )
}

#[test]
fn each_effect_counts_every_return_of_its_own_ordinal_in_any_order() {
    let rows = returned([3, 1, 3].map(Value::Int64));
    assert_eq!(ordinal_counts(&rows, 4).unwrap(), [1, 0, 2, 0]);
}

#[test]
fn a_result_naming_no_presented_effect_or_not_one_integer_is_a_broken_adapter_contract() {
    for rows in [
        Returned(vec![
            Row(vec![Value::Int64(1), Value::Int64(9)]),
            Row(vec![Value::Int64(2), Value::Int64(9)]),
        ]),
        Returned(vec![Row(Vec::new())]),
        returned([Value::Int64(1), Value::Int64(3)]),
        returned([Value::Int64(0)]),
        returned([Value::Int64(-1)]),
        returned([Value::Boolean(true)]),
    ] {
        let refused = ordinal_counts(&rows, 2).unwrap_err();
        assert_eq!(
            (refused.kind(), refused.code()),
            (
                crate::error::ErrorKind::Internal,
                "write-result-integrity-violated"
            )
        );
    }
}

/// An adapter speaking `dialect` that records whether it was opened, and
/// opens nothing.
struct Recorded {
    dialect: &'static Dialect,
    opened: AtomicBool,
}

impl DatabaseAdapter for Recorded {
    fn dialect(&self) -> &'static Dialect {
        self.dialect
    }

    fn open(&self, _: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        self.opened.store(true, Ordering::SeqCst);
        Box::pin(async {
            Err(PortError::Acquisition(AcquisitionError::new(
                AcquisitionReason::Closed,
                None,
            )))
        })
    }
}

/// What opening a root on `adapter` with `capacity` statements answers at
/// its first poll, serving a model placed for Postgres.
fn opened(adapter: &Recorded, capacity: usize) -> Result<Runtime<()>, Error> {
    let selection = wallet_selection(&Dialect::POSTGRES, "wallet", "a");
    let opening = Runtime::open(
        adapter,
        Arc::new(ServingModel::new(selection)),
        capacity,
        Box::new(crate::value::Timestamp::now),
    );
    match pin!(opening).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(opened) => opened,
        Poll::Pending => unreachable!("the recorded adapter answers at once"),
    }
}

#[test]
fn a_binding_for_another_backend_is_refused_before_the_adapter_opens() {
    let adapter = Recorded {
        dialect: &Dialect::UNSPOKEN,
        opened: AtomicBool::new(false),
    };
    let refused = opened(&adapter, 1).unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.edition()),
        (
            crate::error::ErrorKind::Usage,
            "connect-backend-mismatch",
            None
        )
    );
    assert!(!adapter.opened.load(Ordering::SeqCst));
}

#[test]
fn a_statement_cache_of_no_statements_is_refused_before_the_backend_and_the_adapter() {
    let adapter = Recorded {
        dialect: &Dialect::UNSPOKEN,
        opened: AtomicBool::new(false),
    };
    let refused = opened(&adapter, 0).unwrap_err();
    assert_eq!(refused.code(), "statement-cache-capacity-invalid");
    assert!(!adapter.opened.load(Ordering::SeqCst));
    let speaking = Recorded {
        dialect: &Dialect::POSTGRES,
        opened: AtomicBool::new(false),
    };
    assert_eq!(
        opened(&speaking, 1).unwrap_err().code(),
        "connection-unavailable"
    );
    assert!(speaking.opened.load(Ordering::SeqCst));
}

/// A selection named `edition` of a model holding `Wallet` at the table
/// `table`, placed for `dialect` in the schema `px`.
fn wallet_selection(dialect: &'static Dialect, table: &str, edition: &str) -> ModelSelection<()> {
    let model = form_model(vec![
        EntityDeclaration::new(EntityIdentity::new(None, "Wallet"))
            .table(Some(table.to_owned()))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap();
    let binding = Binding::new(
        dialect,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    ModelSelection::prepare(model, &binding, edition, ()).unwrap()
}

#[test]
fn a_candidate_for_another_backend_is_refused_before_its_breaking_changes_and_staleness() {
    let a = wallet_selection(&Dialect::POSTGRES, "wallet", "a");
    let serving = ServingModel::new(a.clone());
    let b = wallet_selection(&Dialect::POSTGRES, "wallet", "b");
    serving.publish(b, &a).unwrap();
    let elsewhere = wallet_selection(&Dialect::UNSPOKEN, "purse", "c");
    let refused = serving.publish(elsewhere, &a).unwrap_err();
    assert_eq!(
        (
            refused.kind(),
            refused.code(),
            refused.as_breaking_changes(),
            refused.as_publication_conflict(),
            refused.edition()
        ),
        (
            crate::error::ErrorKind::Usage,
            "publication-backend-mismatch",
            None,
            None,
            None
        )
    );
    assert_eq!(serving.current().edition(), "b");
}
