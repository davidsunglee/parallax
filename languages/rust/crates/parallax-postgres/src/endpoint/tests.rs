use std::time::Duration;

use parallax_core::Password;

use super::{PoolOptions, PostgresEndpoint};

fn endpoint() -> PostgresEndpoint {
    PostgresEndpoint::new(
        "host=localhost user=app dbname=app",
        Password::new("secret"),
    )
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
fn debug_output_omits_the_connection_string_and_secret() {
    let rendered = format!("{:?}", endpoint());
    assert!(!rendered.contains("secret") && !rendered.contains("dbname"));
}
