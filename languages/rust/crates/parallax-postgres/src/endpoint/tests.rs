use std::time::Duration;

use parallax_core::{ConfigurationError, Password};

use super::{PoolOptions, PostgresEndpoint};

fn endpoint() -> PostgresEndpoint {
    PostgresEndpoint::new(
        "host=localhost user=app dbname=app",
        Password::new("secret"),
    )
}

fn refusal(endpoint: &PostgresEndpoint) -> Option<ConfigurationError> {
    endpoint.pool().validated().err()
}

#[test]
fn the_defaults_match_the_binding() {
    assert_eq!(
        endpoint().pool(),
        PoolOptions {
            max_size: 10,
            min_size: 1,
            max_waiting: None,
            max_lifetime: Duration::from_secs(3600),
            idle_timeout: Duration::from_secs(600),
        }
    );
}

#[test]
fn inconsistent_pool_options_are_refused() {
    let refused: Vec<_> = [
        endpoint().max_size(0),
        endpoint().max_size(2).min_size(3),
        endpoint().max_lifetime(Duration::ZERO),
        endpoint().idle_timeout(Duration::ZERO),
    ]
    .into_iter()
    .map(|endpoint| refusal(&endpoint))
    .collect();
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

#[test]
fn a_minimum_of_zero_and_a_queue_of_zero_are_accepted() {
    assert_eq!(refusal(&endpoint().min_size(0).max_waiting(0)), None);
}

#[test]
fn upkeep_runs_within_half_of_the_shortest_limit() {
    let periods: Vec<_> = [
        endpoint(),
        endpoint().idle_timeout(Duration::from_millis(200)),
        endpoint().max_lifetime(Duration::from_millis(100)),
        endpoint().idle_timeout(Duration::from_nanos(1)),
    ]
    .into_iter()
    .map(|endpoint| endpoint.pool().upkeep_period())
    .collect();
    assert_eq!(
        periods,
        [
            Duration::from_millis(500),
            Duration::from_millis(100),
            Duration::from_millis(50),
            Duration::from_millis(1),
        ]
    );
}

#[test]
fn a_connection_string_carrying_a_password_is_refused() {
    let refused = PostgresEndpoint::new("host=localhost password=leaked", Password::new("secret"))
        .driver_config()
        .err();
    assert_eq!(
        refused,
        Some(ConfigurationError::new(
            "a connection string must not carry a password: pass it as the endpoint's credential"
        ))
    );
}

#[test]
fn an_unreadable_connection_string_is_refused() {
    let refused = PostgresEndpoint::new("host='unterminated", Password::new("secret"))
        .driver_config()
        .err();
    assert_eq!(
        refused,
        Some(ConfigurationError::new(
            "the connection string cannot be read"
        ))
    );
}

#[test]
fn debug_output_omits_the_connection_string_and_secret() {
    let rendered = format!("{:?}", endpoint());
    assert!(!rendered.contains("secret") && !rendered.contains("dbname"));
}
