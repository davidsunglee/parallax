mod common;

use std::sync::Arc;

use common::{WriterLeases, database, eventually, open, open_routes, sampled};
use parallax_core::{
    DatabasePort, PoolMeasurements, PoolMetricsSource, PoolPurpose, PoolSample, Route,
    RouteReadiness,
};

/// What the writer's pool for `purpose` measures.
fn measured(runtime: &dyn DatabasePort, purpose: PoolPurpose) -> PoolMeasurements {
    let (measurements, readiness) = sampled(runtime, Route::Writer, purpose).unwrap();
    assert_eq!(readiness, RouteReadiness::Verified);
    measurements
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_publishes_one_stable_source_for_each_pool_it_keeps() {
    let database = database().await;
    let published = |runtime: &dyn DatabasePort| {
        let sources = runtime.pool_metrics_sources();
        let again = runtime.pool_metrics_sources();
        assert!(sources.iter().zip(&again).all(|(a, b)| Arc::ptr_eq(a, b)));
        let pool = |source: &Arc<dyn PoolMetricsSource>| (source.route(), source.purpose());
        sources.iter().map(pool).collect::<Vec<_>>()
    };
    let writer = (Route::Writer, PoolPurpose::Application);
    let reservations = (Route::Writer, PoolPurpose::Reservation);
    let alone = open(database.endpoint()).await.unwrap();
    assert_eq!(published(alone.as_ref()), [writer, reservations]);
    let routed = open_routes(database.endpoint(), database.reader_endpoint())
        .await
        .unwrap();
    let reader = (Route::Reader, PoolPurpose::Application);
    assert_eq!(published(routed.as_ref()), [writer, reader, reservations]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sample_reads_the_pool_as_it_stands() {
    let database = database().await;
    let runtime = open(database.endpoint().min_size(1).max_size(2))
        .await
        .unwrap();
    let runtime = runtime.as_ref();
    let resting = PoolMeasurements {
        min_size: 1,
        max_size: 2,
        managed: 1,
        idle: 1,
        waiting: 0,
    };
    assert_eq!(measured(runtime, PoolPurpose::Application), resting);

    let source = runtime.login_source();
    let first = source.lease(None).await.unwrap();
    let second = source.lease(None).await.unwrap();
    let waiting = async {
        eventually("the third caller waiting", || async {
            measured(runtime, PoolPurpose::Application).waiting == 1
        })
        .await;
        let full = PoolMeasurements {
            managed: 2,
            idle: 0,
            waiting: 1,
            ..resting
        };
        assert_eq!(measured(runtime, PoolPurpose::Application), full);
        drop(first);
    };
    let (third, ()) = tokio::join!(source.lease(None), waiting);
    drop((second, third.unwrap()));
    let rested = PoolMeasurements {
        managed: 2,
        idle: 2,
        ..resting
    };
    assert_eq!(measured(runtime, PoolPurpose::Application), rested);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_reservations_pool_is_measured_apart_from_the_writer_s() {
    let database = database().await;
    let runtime = open(database.endpoint()).await.unwrap();
    let unopened = PoolMeasurements {
        min_size: 0,
        max_size: 1,
        managed: 0,
        idle: 0,
        waiting: 0,
    };
    let reservations = || measured(runtime.as_ref(), PoolPurpose::Reservation);
    let application = measured(runtime.as_ref(), PoolPurpose::Application);
    assert_eq!(reservations(), unopened);
    let _reserving = runtime.acquire_for_reservation().await.unwrap();
    let leased = PoolMeasurements {
        managed: 1,
        ..unopened
    };
    assert_eq!(reservations(), leased);
    assert_eq!(
        measured(runtime.as_ref(), PoolPurpose::Application),
        application
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retained_source_is_detached_once_its_runtime_closes_or_is_dropped() {
    let database = database().await;
    for closes in [true, false] {
        let runtime = open_routes(database.endpoint(), database.reader_endpoint())
            .await
            .unwrap();
        let sources = runtime.pool_metrics_sources();
        let login = runtime.login_source();
        let _leased = login.lease(None).await.unwrap();
        if closes {
            runtime.close();
        } else {
            drop(runtime);
        }
        for source in sources {
            assert!(matches!(source.sample(), PoolSample::Detached));
        }
    }
}
