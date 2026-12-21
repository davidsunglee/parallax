//! Publishing to a Serving Model through core's public items: which
//! statements a root's adoption pairs with each publication, and the swap
//! competing publishers race for.

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::{Pin, pin};
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::Duration;

use parallax_core::{
    AttributeDeclaration, Binding, ConnectionSource, DatabaseAdapter, DatabaseAuthorization,
    DatabasePort, DeclaredRoutes, Dialect, EntityDeclaration, EntityIdentity, ErrorKind, Location,
    ModelSelection, NeutralType, PortConnection, PortError, PortFuture, PrimaryKeyGeneration,
    Runtime, ServingModel, TaskId, form_model,
};

/// An adapter whose port opens and leases nothing.
struct Idle;

impl DatabaseAdapter for Idle {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn open(&self, _: NonZeroUsize) -> PortFuture<'_, Box<dyn DatabasePort>> {
        Box::pin(async { Ok(Box::new(Idle) as Box<dyn DatabasePort>) })
    }
}

impl DatabasePort for Idle {
    fn dialect(&self) -> &'static Dialect {
        &Dialect::POSTGRES
    }

    fn declared_routes(&self) -> DeclaredRoutes {
        DeclaredRoutes { reader: None }
    }

    fn login_identity(&self) -> Arc<str> {
        unreachable!("publishing runs no work")
    }

    fn login_source(&self) -> Arc<dyn ConnectionSource> {
        unreachable!("publishing runs no work")
    }

    fn principal_source(
        &self,
        _: DatabaseAuthorization,
    ) -> Result<Arc<dyn ConnectionSource>, PortError> {
        unreachable!("publishing runs no work")
    }

    fn acquire_for_reservation(&self) -> PortFuture<'_, Box<dyn PortConnection>> {
        unreachable!("publishing allocates no key")
    }

    fn current_task(&self) -> Option<TaskId> {
        None
    }

    fn wait(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }

    fn close(&self) {}
}

/// A selection named `edition` of a model holding `Wallet`, placed in the
/// schema `px`.
fn wallet(edition: &str) -> ModelSelection<()> {
    let model = form_model(vec![
        EntityDeclaration::new(EntityIdentity::new(None, "Wallet"))
            .table(Some("wallet"))
            .attributes([AttributeDeclaration::new("id", NeutralType::Int64, None)
                .primary_key(Some(PrimaryKeyGeneration::ApplicationAssigned))]),
    ])
    .unwrap();
    let binding = Binding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(Location::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    ModelSelection::prepare(model, &binding, edition, ()).unwrap()
}

/// A root on the idle adapter serving what `serving_model` holds.
fn root(serving_model: &Arc<ServingModel<()>>) -> Runtime<()> {
    let opening = Runtime::open(
        &Idle,
        Arc::clone(serving_model),
        8,
        Box::new(parallax_core::Timestamp::now),
    );
    match pin!(opening).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(opened) => opened.unwrap(),
        Poll::Pending => unreachable!("the idle adapter opens at once"),
    }
}

#[test]
fn a_root_starts_cold_after_every_publication_even_of_a_selection_it_served_before() {
    let a = wallet("a");
    let serving = Arc::new(ServingModel::new(a.clone()));
    let root = root(&serving);
    let before = root.adopt();
    let b = wallet("b");
    serving.publish(b.clone(), &a).unwrap();
    serving.publish(a.clone(), &b).unwrap();
    let after = root.adopt();
    assert_eq!(
        (before.edition().as_str(), after.edition().as_str()),
        ("a", "a")
    );
    assert!(
        !Arc::ptr_eq(&before, &after),
        "the root missed b, and a published again starts its statements afresh"
    );
    assert!(Arc::ptr_eq(&after, &root.adopt()));
}

#[test]
fn roots_composed_from_one_serving_model_each_render_their_own_statements() {
    let serving = Arc::new(ServingModel::new(wallet("a")));
    let (first, second) = (root(&serving), root(&serving));
    let (one, other) = (first.adopt(), second.adopt());
    assert_eq!(one.edition(), other.edition());
    assert!(!Arc::ptr_eq(&one, &other));
}

#[test]
fn of_publishers_expecting_one_selection_exactly_one_swaps_and_each_other_learns_the_winner() {
    let a = wallet("a");
    let serving = Arc::new(ServingModel::new(a.clone()));
    let start = Arc::new(Barrier::new(8));
    let outcomes: Vec<(String, Result<(), parallax_core::Error>)> = (0..8)
        .map(|publisher| {
            let (serving, expected, start) = (Arc::clone(&serving), a.clone(), Arc::clone(&start));
            thread::spawn(move || {
                let edition = format!("b{publisher}");
                let candidate = wallet(&edition);
                start.wait();
                (edition, serving.publish(candidate, &expected))
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|publisher| publisher.join().unwrap())
        .collect();
    let winners: Vec<&str> = outcomes
        .iter()
        .filter(|(_, outcome)| outcome.is_ok())
        .map(|(edition, _)| edition.as_str())
        .collect();
    let [winner] = winners[..] else {
        panic!("one publisher swaps, not {winners:?}");
    };
    assert_eq!(serving.current().edition(), winner);
    for refused in outcomes
        .iter()
        .filter_map(|(_, outcome)| outcome.as_ref().err())
    {
        let conflict = refused.as_publication_conflict().unwrap();
        assert_eq!(
            (
                refused.kind(),
                refused.code(),
                conflict.expected().as_str(),
                conflict.held().as_str()
            ),
            (ErrorKind::Conflict, "publication-conflict", "a", winner)
        );
    }
}
