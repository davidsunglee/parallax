//! The examples of the usage guide's chapter on errors.

mod shop;

use parallax::prelude::*;
use parallax::{Database, RetryPolicy, ScopedDatabase};
use parallax_fixture_db::TestDatabase;
use parallax_postgres::PostgresAdapter;
use shop::{Customer, Order};

/// A missing object, a stated version no row holds, a key already taken, and a
/// write of a node its transaction did not read.
async fn failures(db: &ScopedDatabase) -> [parallax::Error; 4] {
    let order = db.find(Order::filter(|o| o.id.eq(1))).one().await.unwrap();
    let missing = db.find(Order::filter(|o| o.id.eq(9))).one().await;
    let stale = db
        .transact(async |tx| {
            let target = Order::if_version(9, order.version());
            tx.amend(target.edit(|o| o.status.set("lost"))).await
        })
        .await;
    let taken = db
        .transact(async |tx| {
            let ada = Customer {
                id: 1,
                name: "Ada".to_owned(),
                email: None,
                address: None,
            };
            tx.insert(ada).await.map(drop)
        })
        .await;
    let mistake = db
        .transact(async |tx| tx.amend(order.edit(|o| o.status.set("late"))).await)
        .await;
    [
        missing.unwrap_err(),
        stale.unwrap_err(),
        taken.unwrap_err(),
        mistake.unwrap_err(),
    ]
}

/// What a caller gets where another transaction changes the order after this one
/// reads it, and nothing replays the work.
async fn conflict(database: &TestDatabase, db: &ScopedDatabase) -> parallax::Error {
    db.with_retry_policy(RetryPolicy::new(0))
        .transact(async |tx| {
            let order = tx.find(Order::filter(|o| o.id.eq(1))).one().await?;
            database
                .query("update shop.orders set version = version + 1 where id = 1")
                .await;
            tx.amend(order.edit(|o| o.status.set("late"))).await
        })
        .await
        .unwrap_err()
}

/// What a read of a reader where nothing listens gets.
async fn outage(database: &TestDatabase) -> parallax::Error {
    let adapter = PostgresAdapter::builder(database.endpoint())
        .reader(database.unreachable_reader_endpoint())
        .build();
    let database = Database::connect(adapter, shop::model().unwrap(), shop::binding())
        .await
        .unwrap();
    let customers = database.using_database_login().find(Customer::all()).await;
    customers.unwrap_err()
}

#[tokio::test]
async fn the_kind_of_an_error_says_how_to_answer_it() {
    // example: errors-kind
    use parallax::ErrorKind;

    fn http_status(error: &parallax::Error) -> u16 {
        match error.kind() {
            ErrorKind::NoResult => 404,
            ErrorKind::Conflict => 409,
            ErrorKind::Precondition => 412,
            _ if error.is_transient() => 503,
            _ => 500,
        }
    }
    // /example

    let (database, db) = shop::open().await;
    let failures = failures(&db).await;
    let answered = failures.each_ref().map(http_status);
    assert_eq!(answered, [404, 412, 500, 500], "{failures:?}");
    assert_eq!(failures[2].kind(), ErrorKind::Database);
    assert_eq!(failures[3].kind(), ErrorKind::Usage);
    assert_eq!(failures[3].code(), "write-evidence-unavailable");
    let transient = [conflict(&database, &db).await, outage(&database).await];
    assert!(transient.iter().all(parallax::Error::is_transient));
    let answered = transient.each_ref().map(http_status);
    assert_eq!(answered, [409, 503], "{transient:?}");
}

#[tokio::test]
async fn a_unique_violation_names_the_index_that_refused_it() {
    // example: errors-unique
    use parallax::{DatabaseError, ScopedDatabase};

    use crate::shop::Customer;

    async fn register(db: &ScopedDatabase, id: i64, email: &str) -> Result<bool, parallax::Error> {
        let inserted = db
            .transact::<parallax::Error, _>(async |tx| {
                let customer = Customer {
                    id,
                    name: "New customer".to_owned(),
                    email: Some(email.to_owned()),
                    address: None,
                };
                tx.insert(customer).await?;
                Ok(())
            })
            .await;
        let Err(error) = inserted else {
            return Ok(true);
        };
        match error
            .as_database_error()
            .and_then(DatabaseError::violated_index)
        {
            Some("customer_email") => Ok(false),
            _ => Err(error),
        }
    }
    // /example

    let (_database, db) = shop::open().await;
    assert!(register(&db, 4, "new@example.com").await.unwrap());
    let stored = db.find(Customer::filter(|c| c.id.eq(4))).one().await;
    assert_eq!(stored.unwrap().name, "New customer");
    assert!(!register(&db, 5, "new@example.com").await.unwrap());
    let same_key = register(&db, 4, "other@example.com").await.unwrap_err();
    let same_key = same_key.as_database_error().unwrap();
    assert_eq!(same_key.violated_index(), Some("customer_pkey"));
}

#[tokio::test]
async fn a_checked_read_hands_out_the_rows_the_model_does_not_admit() {
    // example: errors-checked
    use parallax::ScopedDatabase;
    use parallax::prelude::*;

    use crate::shop::Customer;

    async fn audit(db: &ScopedDatabase) -> Result<(usize, Vec<String>), parallax::Error> {
        let mut customers = db.stream(Customer::all()).checked();
        let (mut valid, mut invalid) = (0, Vec::new());
        while let Some(customer) = customers.try_next().await? {
            match customer {
                Ok(_) => valid += 1,
                Err(root) => invalid.push(root.to_string()),
            }
        }
        Ok((valid, invalid))
    }
    // /example

    let (database, db) = shop::open().await;
    database
        .query("update shop.customer set address = '{\"city\": \"Paris\"}' where id = 2")
        .await;
    let (valid, invalid) = audit(&db).await.unwrap();
    let missing = "Customer [Int64(2)]: the field address.street holds no value, which it requires";
    assert_eq!((valid, invalid), (2, vec![missing.to_owned()]));
    let refused = db.find(Customer::all()).await.unwrap_err();
    assert_eq!(refused.kind(), parallax::ErrorKind::InvalidData);
}
