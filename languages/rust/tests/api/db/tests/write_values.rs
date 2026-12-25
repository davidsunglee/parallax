//! Which write verbs accept a value, decided by the source that produced it
//! and by the attempt that read it, over the corpus's `Account` model and
//! fixture rows. Every write here is refused or assigns nothing, so none
//! reaches a statement.

mod common;

use std::path::Path;
use std::sync::OnceLock;

use common::{AppError, TestDatabase, adapter, binding, failure, log_writes, logged_writes};
use parallax::prelude::*;
use parallax::{Database, DomainModel, Edit, ErrorKind, Numeric, ScopedDatabase, TypedQuery};
use parallax_descriptor::{check_drift, from_yaml};
use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

/// The corpus's `Account`, declared as an application would.
#[derive(Entity, Debug)]
#[parallax(
    namespace = "parallax.compatibility",
    table = "account",
    optimistic_locking(version: i32)
)]
#[parallax(index("account_owner", attributes(owner)))]
pub struct Account {
    #[parallax(primary_key)]
    pub id: i64,
    #[parallax(max_length = 64)]
    pub owner: String,
    #[parallax(numeric(18, 2))]
    pub balance: Numeric,
}

fn model() -> TypedModel {
    TypedModel::builder().entity::<Account>().build().unwrap()
}

fn shared_model() -> DomainModel {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../core/compatibility/models/account.yaml");
    from_yaml(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// A database holding the corpus's `Account` table and fixture rows, which
/// logs every statement that writes them.
async fn database() -> TestDatabase {
    let shared = shared_model();
    check_drift(model().domain_model(), &shared).unwrap();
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
    Database::connect(adapter(database), model(), binding())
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

/// Amends with the edit `edit` builds, in a new attempt, answering what the
/// amendment answered.
async fn amended_in_a_new_attempt<E: Into<Edit<Account>>>(
    db: &ScopedDatabase,
    edit: impl Fn() -> E,
) -> Result<(), parallax::Error> {
    db.transact(async |tx| Ok::<_, AppError>(tx.amend(edit()).await))
        .await
        .unwrap()
}

fn linus() -> TypedQuery<Account> {
    Account::filter(|a| a.id.eq(2))
}

const USAGE: ErrorKind = ErrorKind::Usage;

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_of_an_object_no_read_produced_is_refused_as_not_stored() {
    let database = database().await;
    let db = scope(&database).await;
    // A struct no read produced cannot be handed to `amend` at all. An object
    // inserted by an attempt that has ended carries no read and no standing
    // authority, so it is the value of that provenance an amendment can take.
    let unmanaged = OnceLock::new();
    let declined = db
        .transact(async |tx| {
            let inserted = tx
                .insert(Account {
                    id: 91,
                    owner: "Unmanaged".to_owned(),
                    balance: "0.00".parse().unwrap(),
                })
                .await?;
            unmanaged.set(inserted).unwrap();
            Err::<(), _>(AppError::Declined)
        })
        .await;
    assert!(matches!(declined, Err(AppError::Declined)));
    let unmanaged = unmanaged.get().unwrap();
    assert_eq!(
        failure(amended_in_a_new_attempt(&db, || unmanaged.edit(|_| {})).await),
        (USAGE, "write-value-not-stored")
    );
    assert_untouched(&database).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_object_this_attempt_read_is_amended_without_a_statement() {
    let database = database().await;
    let db = scope(&database).await;
    db.transact(async |tx| {
        let linus = tx.find(linus()).one().await?;
        tx.amend(linus.edit(|_| {})).await?;
        Ok::<_, AppError>(())
    })
    .await
    .unwrap();
    assert_untouched(&database).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_amendment_of_an_object_another_database_read_is_refused_as_foreign() {
    let database = database().await;
    let db = scope(&database).await;
    let other = scope(&database).await;
    let theirs = other
        .transact(async |theirs| Ok::<_, AppError>(theirs.find(linus()).one().await?))
        .await
        .unwrap();
    assert_eq!(
        failure(amended_in_a_new_attempt(&db, || theirs.edit(|_| {})).await),
        (USAGE, "write-value-foreign-lifecycle")
    );
    assert_untouched(&database).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_object_a_standalone_read_produced_backs_no_amendment() {
    let database = database().await;
    let db = scope(&database).await;
    let standalone = db.find(linus()).one().await.unwrap();
    assert_eq!(
        failure(amended_in_a_new_attempt(&db, || standalone.edit(|_| {})).await),
        (USAGE, "write-evidence-unavailable")
    );
    assert_untouched(&database).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_object_a_read_only_transaction_read_backs_no_amendment() {
    let database = database().await;
    let db = scope(&database).await;
    let read_only = db
        .read_only(async |tx| Ok::<_, AppError>(tx.find(linus()).one().await?))
        .await
        .unwrap();
    assert_eq!(
        failure(amended_in_a_new_attempt(&db, || read_only.edit(|_| {})).await),
        (USAGE, "write-evidence-unavailable")
    );
    assert_untouched(&database).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_object_an_earlier_attempt_read_backs_no_amendment() {
    let database = database().await;
    let db = scope(&database).await;
    let earlier = db
        .transact(async |tx| Ok::<_, AppError>(tx.find(linus()).one().await?))
        .await
        .unwrap();
    assert_eq!(
        failure(amended_in_a_new_attempt(&db, || earlier.edit(|_| {})).await),
        (USAGE, "write-evidence-unavailable")
    );
    assert_untouched(&database).await;
}
