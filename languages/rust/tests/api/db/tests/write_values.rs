//! The amendment of an object another database read, over the corpus's
//! `Account` model and fixture rows, refused before any statement.

#[path = "../../cases/models/account.rs"]
mod account;
mod common;

use std::path::Path;

use account::Account;
use common::{AppError, TestDatabase, adapter, binding, failure, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{Database, DomainModel, ErrorKind, ScopedDatabase};
use parallax_descriptor::{check_drift, from_yaml};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

fn shared_model() -> DomainModel {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../core/compatibility/models/account.yaml");
    from_yaml(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// A database holding the corpus's `Account` table and fixture rows, which
/// logs every statement that writes them.
async fn database() -> TestDatabase {
    let shared = shared_model();
    check_drift(account::model().unwrap().domain_model(), &shared).unwrap();
    let database = provisioner().provision(&PINNED_POSTGRES).await;
    database.create_tables(&shared, binding()).await;
    database
        .query(
            "insert into px.account (id, owner, balance, version) values \
             (1, 'Ada', 100.00, 1), (2, 'Linus', 250.00, 1), (3, 'Grace', 10.00, 1)",
        )
        .await;
    log_writes(&database, "px.account").await;
    database
}

async fn connect(database: &TestDatabase) -> Database {
    Database::connect(adapter(database), account::model().unwrap(), binding())
        .await
        .unwrap()
}

async fn scope(database: &TestDatabase) -> ScopedDatabase {
    connect(database).await.using_database_login()
}

/// Asserts that no statement wrote an account and that the fixture rows
/// stand as loaded: an amendment that reached the database would have
/// advanced a version.
async fn assert_untouched(database: &TestDatabase) {
    assert_eq!(logged_writes(database).await, Vec::<String>::new());
    let accounts: Vec<String> = database
        .query("select id, owner, balance, version from px.account order by id")
        .await
        .into_iter()
        .map(|row| row.into_iter().flatten().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        accounts,
        ["1 Ada 100.00 1", "2 Linus 250.00 1", "3 Grace 10.00 1"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_of_an_object_another_database_read_is_refused_as_foreign() {
    let database = database().await;
    let db = scope(&database).await;
    let other = scope(&database).await;
    let linus = || Account::filter(|a| a.id.eq(2));
    let theirs = other
        .transact(async |theirs| Ok::<_, AppError>(theirs.find(linus()).one().await?))
        .await
        .unwrap();
    let amended = db
        .transact(async |tx| Ok::<_, AppError>(tx.amend(theirs.edit(|_| {})).await))
        .await
        .unwrap();
    assert_eq!(
        failure(amended),
        (ErrorKind::Usage, "write-value-foreign-lifecycle")
    );
    assert_untouched(&database).await;
}
