mod common;

use std::time::Duration;

use common::{WriterLeases, database, open, open_adapter, open_within};
use parallax_core::{ConfigurationError, DatabaseAdapter, Password, PortError};
use parallax_postgres::{PostgresAdapter, ReaderStartup};

fn configuration(error: Option<&PortError>) -> Option<ConfigurationError> {
    match error {
        Some(PortError::Configuration(error)) => Some(*error),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn open_refuses_inconsistent_pool_options() {
    let database = database().await;
    let mut refused = Vec::new();
    for endpoint in [
        database.endpoint().max_size(0),
        database.endpoint().max_size(2).min_size(3),
        database.endpoint().max_lifetime(Duration::ZERO),
        database.endpoint().idle_timeout(Duration::ZERO),
    ] {
        refused.push(configuration(open(endpoint).await.err().as_ref()));
    }
    assert_eq!(
        refused,
        [
            Some(ConfigurationError::new("max_size must be at least 1")),
            Some(ConfigurationError::new("min_size must not exceed max_size")),
            Some(ConfigurationError::new("max_lifetime must be positive")),
            Some(ConfigurationError::new("idle_timeout must be positive")),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn open_refuses_a_zero_acquisition_budget() {
    let database = database().await;
    let refused = open_within(database.endpoint(), Duration::ZERO).await.err();
    assert_eq!(
        configuration(refused.as_ref()),
        Some(ConfigurationError::new("acquire_timeout must be positive"))
    );
    assert_eq!(
        refused.map(|error| error.to_string()).as_deref(),
        Some("the database configuration is invalid: acquire_timeout must be positive")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn open_refuses_a_reader_s_startup_without_a_reader() {
    let database = database().await;
    for startup in [ReaderStartup::Required, ReaderStartup::Deferrable] {
        let adapter = PostgresAdapter::builder(database.endpoint()).reader_startup(startup);
        let refused = open_adapter(adapter, Duration::from_secs(10)).await.err();
        assert_eq!(
            configuration(refused.as_ref()),
            Some(ConfigurationError::new(
                "reader_startup states how a reader starts, and the adapter has none"
            ))
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_minimum_of_zero_and_a_queue_of_zero_are_accepted() {
    let database = database().await;
    let runtime = open(database.endpoint().min_size(0).max_waiting(0))
        .await
        .unwrap();
    runtime
        .login_source()
        .lease(None)
        .await
        .unwrap()
        .release()
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_adapter_declares_its_dialect() {
    let database = database().await;
    let adapter = PostgresAdapter::builder(database.endpoint()).build();
    assert_eq!(adapter.dialect().name(), "postgres");
}

#[tokio::test(flavor = "multi_thread")]
async fn debug_output_omits_the_connection_string_and_secret() {
    let database = database().await;
    let rendered = format!("{:?}", database.endpoint_with(Password::new("secret")));
    assert!(!rendered.contains("secret") && !rendered.contains("dbname"));
}
