use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use super::{ModelSelection, Runtime, ServingModel};
use crate::database_binding::{Binding, Location};
use crate::dialect::Dialect;
use crate::error::Error;
use crate::form_model;
use crate::model::{AttributeDeclaration, EntityDeclaration, EntityIdentity, PrimaryKeyGeneration};
use crate::port::{
    AcquisitionError, AcquisitionReason, DatabaseAdapter, DatabasePort, PortError, PortFuture,
};
use crate::value::NeutralType;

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
