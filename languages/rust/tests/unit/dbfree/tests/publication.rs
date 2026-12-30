//! Publishing to a Serving Model through core's public items: which
//! statements a root's adoption pairs with each publication, and the swap
//! competing publishers race for.

mod scripted_port;

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Waker};
use std::thread;

use parallax_core::{
    AttributeDeclaration, DatabaseBinding, DatabaseLocation, DatabaseRuntime, Dialect,
    EntityDeclaration, EntityIdentity, ErrorKind, ModelSelection, NeutralType,
    PrimaryKeyGeneration, ServingModel, form_model,
};
use scripted_port::ScriptedPort;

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
    let binding = DatabaseBinding::new(
        &Dialect::POSTGRES,
        "schema",
        Some(DatabaseLocation::new(vec!["px".to_owned()])),
        [],
        [],
        [],
    );
    ModelSelection::prepare(model, &binding, edition, ()).unwrap()
}

/// A root on `port` serving what `serving_model` holds.
fn root(port: &ScriptedPort, serving_model: &Arc<ServingModel<()>>) -> DatabaseRuntime<()> {
    let opening = DatabaseRuntime::open(
        port,
        Arc::clone(serving_model),
        8,
        Box::new(parallax_core::Timestamp::now),
        Vec::new(),
    );
    match pin!(opening).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(opened) => opened.unwrap(),
        Poll::Pending => unreachable!("the scripted adapter opens at once"),
    }
}

#[test]
fn a_root_starts_cold_after_every_publication_even_of_a_selection_it_served_before() {
    let a = wallet("a");
    let serving = Arc::new(ServingModel::new(a.clone()));
    let port = ScriptedPort::answering([]);
    let root = root(&port, &serving);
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
    assert_eq!(port.calls(), []);
}

#[test]
fn roots_composed_from_one_serving_model_each_render_their_own_statements() {
    let serving = Arc::new(ServingModel::new(wallet("a")));
    let port = ScriptedPort::answering([]);
    let (first, second) = (root(&port, &serving), root(&port, &serving));
    let (one, other) = (first.adopt(), second.adopt());
    assert_eq!(one.edition(), other.edition());
    assert!(!Arc::ptr_eq(&one, &other));
    assert_eq!(port.calls(), []);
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
