mod common;

use common::{Wallet, failure, model};
use parallax::prelude::*;
use parallax::{BindingDocument, BindingPhase, Database, Error, ErrorKind};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};
use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresSequence, PostgresTable};

/// The refusal of `binding`, which comes before the adapter is opened: the
/// endpoint names a database the server does not hold.
async fn refusal(binding: PostgresBinding) -> Error {
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    let adapter = PostgresAdapter::builder(database.missing_database_endpoint()).build();
    Database::connect(adapter, model(), binding)
        .await
        .unwrap_err()
}

fn issues(error: &Error) -> (BindingPhase, Vec<(&'static str, Vec<String>)>) {
    let refusal = error.as_binding_refusal().unwrap();
    (
        refusal.phase(),
        refusal
            .issues()
            .iter()
            .map(|issue| (issue.code(), issue.path().to_vec()))
            .collect(),
    )
}

fn path(segments: &[&str]) -> Vec<String> {
    segments.iter().map(|&segment| segment.to_owned()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binding_that_places_nothing_is_refused_before_anything_is_acquired() {
    let error = refusal(PostgresBinding::default()).await;
    assert_eq!(
        (error.kind(), error.code()),
        (ErrorKind::Usage, "binding-resolution-rejected")
    );
    assert_eq!(
        issues(&error),
        (
            BindingPhase::Resolution,
            vec![
                ("binding-table-unresolved", path(&["entities", "Reading"])),
                ("binding-table-unresolved", path(&["entities", "Wallet"])),
            ]
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binding_refused_for_its_own_shape_reports_every_issue() {
    let error = refusal(
        PostgresBinding::default()
            .default_schema("")
            .namespace("Not A Namespace", "s")
            .entity(Wallet::IDENTITY, PostgresTable::default().name(""))
            .entity(
                parallax::EntityIdentity::new(None, "not canonical"),
                PostgresTable::default().schema("px"),
            )
            .sequence("ids", PostgresSequence::default().name(""))
            .sequence("", PostgresSequence::default().schema("px")),
    )
    .await;
    assert_eq!(error.code(), "binding-definition-rejected");
    assert_eq!(
        issues(&error),
        (
            BindingPhase::Definition,
            vec![
                ("binding-identifier-invalid", path(&["default", "schema"])),
                (
                    "binding-identifier-invalid",
                    path(&["entities", "Wallet", "table"])
                ),
                (
                    "binding-entity-key-invalid",
                    path(&["entities", "not canonical"])
                ),
                (
                    "binding-namespace-key-invalid",
                    path(&["namespaces", "Not A Namespace"])
                ),
                ("binding-sequence-key-invalid", path(&["sequences", ""])),
                (
                    "binding-identifier-invalid",
                    path(&["sequences", "ids", "sequence"])
                ),
            ]
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binding_naming_what_the_model_lacks_is_refused() {
    let error = refusal(
        PostgresBinding::default()
            .default_schema("px")
            .namespace("ledger", "books")
            .entity(
                parallax::EntityIdentity::new(Some("ledger"), "Entry"),
                PostgresTable::default().schema("books"),
            ),
    )
    .await;
    assert_eq!(
        issues(&error),
        (
            BindingPhase::Resolution,
            vec![
                (
                    "binding-entity-unknown",
                    path(&["entities", "ledger.Entry"])
                ),
                ("binding-namespace-unknown", path(&["namespaces", "ledger"])),
            ]
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_owners_placed_in_one_table_collide() {
    let error = refusal(PostgresBinding::default().default_schema("px").entity(
        common::Reading::IDENTITY,
        PostgresTable::default().name("wallet"),
    ))
    .await;
    let refusal = error.as_binding_refusal().unwrap();
    assert_eq!(refusal.issues().len(), 1);
    assert_eq!(refusal.issues()[0].code(), "binding-table-collision");
    assert_eq!(refusal.issues()[0].related().len(), 1);
    assert!(
        error.to_string().contains("binding-table-collision"),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_identifier_longer_than_postgres_keeps_is_refused_at_resolution() {
    let long = "s".repeat(64);
    let error = refusal(
        PostgresBinding::default()
            .default_schema("px")
            .entity(
                Wallet::IDENTITY,
                PostgresTable::default().schema(long.clone()),
            )
            .entity(
                common::Reading::IDENTITY,
                PostgresTable::default().name(long),
            ),
    )
    .await;
    assert_eq!(
        issues(&error).1,
        vec![
            (
                "binding-identifier-invalid",
                path(&["entities", "Reading", "table"])
            ),
            (
                "binding-identifier-invalid",
                path(&["entities", "Wallet", "schema"])
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_reports_its_location_and_its_name_each_refused() {
    let long = "s".repeat(64);
    let error = refusal(
        PostgresBinding::default()
            .entity(
                Wallet::IDENTITY,
                PostgresTable::default()
                    .schema(long.clone())
                    .name(long.clone()),
            )
            .entity(
                common::Reading::IDENTITY,
                PostgresTable::default().name(long),
            ),
    )
    .await;
    assert_eq!(
        issues(&error).1,
        vec![
            ("binding-table-unresolved", path(&["entities", "Reading"])),
            (
                "binding-identifier-invalid",
                path(&["entities", "Reading", "table"])
            ),
            (
                "binding-identifier-invalid",
                path(&["entities", "Wallet", "schema"])
            ),
            (
                "binding-identifier-invalid",
                path(&["entities", "Wallet", "table"])
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_entity_override_outranks_its_namespace_and_the_default() {
    let database = common::database().await;
    database
        .query(
            "create schema vault; create table vault.purses (id bigint primary key, owner text not null, balance bigint not null, note text); \
             insert into vault.purses values (5, 'lin', 7, null)",
        )
        .await;
    let db = Database::connect(
        common::adapter(&database),
        model(),
        common::binding().entity(
            Wallet::IDENTITY,
            PostgresTable::default().schema("vault").name("purses"),
        ),
    )
    .await
    .unwrap()
    .using_database_login();
    let wallet = db.find(Wallet::all()).one().await.unwrap();
    assert_eq!(wallet.owner, "lin");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_to_open_reaches_the_caller_once_the_binding_holds() {
    let error = refusal(common::binding()).await;
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    assert!(failure(Err::<(), _>(error)).1.contains("database"));
}

/// The Postgres binding the JSON text `document` spells.
fn read(document: &str) -> PostgresBinding {
    PostgresBinding::try_from(serde_json::from_str::<BindingDocument>(document).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binding_read_from_a_document_connects() {
    let database = common::database().await;
    let binding =
        read(r#"{"format_version": 1, "backend": "postgres", "default": {"schema": "px"}}"#);
    let db = Database::connect(common::adapter(&database), model(), binding)
        .await
        .unwrap()
        .using_database_login();
    let wallets = db.find(Wallet::all()).await.unwrap();
    assert_eq!(wallets.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binding_read_from_a_document_and_edited_is_judged_again() {
    let binding =
        read(r#"{"format_version": 1, "backend": "postgres", "default": {"schema": "px"}}"#)
            .entity(Wallet::IDENTITY, PostgresTable::default().name(""));
    let error = refusal(binding).await;
    assert_eq!(
        issues(&error),
        (
            BindingPhase::Definition,
            vec![(
                "binding-identifier-invalid",
                path(&["entities", "Wallet", "table"])
            )]
        )
    );
}
