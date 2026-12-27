//! The examples of the usage guide's chapter on operations.

mod common;
mod shop;

use common::eventually;
use parallax::prelude::*;
use parallax::{ErrorKind, ScopedDatabase};
use parallax_fixture_db::{DEFAULT_ROLE, TcpRelay, TestDatabase};
use parallax_telemetry::RESOURCES_TARGET;
use parallax_telemetry_capture::TraceCapture;
use shop::Customer;

/// A reader reached through `relay`, which no connection keeps open unused.
fn reader(server: &TestDatabase, relay: &TcpRelay) -> parallax_postgres::PostgresEndpoint {
    server
        .application_reader_endpoint_through(relay, server.password())
        .min_size(0)
}

/// The shop's server, whose application login may read every table.
async fn server() -> TestDatabase {
    let server = shop::database().await;
    server.grant_tables("shop", DEFAULT_ROLE).await;
    server
}

/// How many customers `db` reads, or why it reads none.
async fn customers(db: &ScopedDatabase) -> Result<usize, (ErrorKind, &'static str)> {
    let customers = db.find(Customer::all()).await;
    customers
        .map(|customers| customers.len())
        .map_err(|error| (error.kind(), error.code()))
}

#[tokio::test]
async fn a_reader_that_is_down_as_the_service_starts_is_reported_to_telemetry() {
    // example: operations-reader
    use std::error::Error;

    use parallax::{Database, ReadPolicy, ScopedDatabase};
    use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint};
    use parallax_telemetry::Telemetry;

    async fn open(
        writer: PostgresEndpoint,
        reader: PostgresEndpoint,
    ) -> Result<Database, Box<dyn Error>> {
        let adapter = PostgresAdapter::builder(writer).reader(reader).build();
        let binding = PostgresBinding::default().default_schema("shop");
        let database = Database::connect(adapter, crate::shop::model()?, binding)
            .add_lifecycle_provider(Telemetry::new())
            .await?;
        Ok(database)
    }

    fn for_pages(db: &ScopedDatabase) -> Result<ScopedDatabase, parallax::Error> {
        db.with_read_policy(ReadPolicy::ReaderPreferred)
    }

    fn for_reports(db: &ScopedDatabase) -> Result<ScopedDatabase, parallax::Error> {
        db.with_read_policy(ReadPolicy::ReaderOnly)
    }
    // /example

    let capture = TraceCapture::default();
    let _installed = capture.install();
    let server = server().await;
    let relay = server.relay().await;
    relay.refuse();
    let reported = || {
        let records = capture.records();
        let resources = records.iter().filter(|r| r.target == RESOURCES_TARGET);
        resources
            .map(|r| r.fields["parallax.readiness"].clone())
            .collect::<Vec<_>>()
    };

    let unobserved = PostgresAdapter::builder(server.application_endpoint())
        .reader(reader(&server, &relay))
        .build();
    let _unobserved = Database::connect(unobserved, shop::model().unwrap(), shop::binding())
        .await
        .unwrap();
    assert!(reported().is_empty(), "{:?}", reported());

    let database = open(server.application_endpoint(), reader(&server, &relay)).await;
    let db = database.unwrap().using_database_login();
    assert_eq!(reported(), ["pending"]);
    let pages = for_pages(&db).unwrap();
    let reports = for_reports(&pages).unwrap();
    let unavailable = Err((ErrorKind::Unavailable, "connection-unavailable"));
    assert_eq!(customers(&pages).await, Ok(3));
    assert_eq!(customers(&reports).await, unavailable);
    assert_eq!(customers(&db).await, unavailable);

    relay.resume();
    eventually("a page reading from the reader", async || {
        customers(&pages).await == Ok(3) && reported() == ["pending", "verified"]
    })
    .await;
    assert_eq!(customers(&reports).await, Ok(3));
}

#[tokio::test]
async fn a_required_reader_that_is_down_fails_the_connection() {
    // example: operations-required
    use std::error::Error;

    use parallax::Database;
    use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint, ReaderStartup};
    use parallax_telemetry::Telemetry;

    async fn open_with_reader(
        writer: PostgresEndpoint,
        reader: PostgresEndpoint,
    ) -> Result<Database, Box<dyn Error>> {
        let adapter = PostgresAdapter::builder(writer)
            .reader(reader)
            .reader_startup(ReaderStartup::Required)
            .build();
        let binding = PostgresBinding::default().default_schema("shop");
        let database = Database::connect(adapter, crate::shop::model()?, binding)
            .add_lifecycle_provider(Telemetry::new())
            .await?;
        Ok(database)
    }
    // /example

    let capture = TraceCapture::default();
    let _installed = capture.install();
    let server = server().await;
    let relay = server.relay().await;
    let open =
        async || open_with_reader(server.application_endpoint(), reader(&server, &relay)).await;
    relay.refuse();
    let refused = open().await.unwrap_err().downcast::<parallax::Error>();
    let refused = refused.unwrap();
    assert_eq!(
        (refused.kind(), refused.code()),
        (ErrorKind::Unavailable, "database-not-ready")
    );
    relay.resume();
    let db = open().await.unwrap().using_database_login();
    assert_eq!(customers(&db).await, Ok(3));
    assert!(!capture.spans().is_empty());
}
