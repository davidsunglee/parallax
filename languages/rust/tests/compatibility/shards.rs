//! The shards a run of the claimed cases is split into, so that the test
//! scheduler runs them in parallel.

/// Hands `$consumer!` every shard as `name: [prefix, ..]`, each prefix one that
/// the names of its case files start with. `m-predicate-` alone would also take
/// the cases of `m-predicate-write`, so such a prefix goes on to a digit.
macro_rules! with_shards {
    ($consumer:ident) => {
        $consumer! {
            concurrency: ["m-concurrency-"],
            database: ["m-database-binding-", "m-db-error-", "m-storage-layout-"],
            inheritance_below_100: ["m-inheritance-0"],
            inheritance_from_100: ["m-inheritance-1"],
            models: ["m-core-", "m-descriptor-", "m-metamodel-", "m-pk-gen-", "m-relationship-"],
            predicate_below_050: [
                "m-predicate-00", "m-predicate-01", "m-predicate-02", "m-predicate-03",
                "m-predicate-04",
            ],
            predicate_from_050: [
                "m-predicate-05", "m-predicate-06", "m-predicate-07", "m-predicate-08",
                "m-predicate-09",
            ],
            predicate_from_100: ["m-predicate-1"],
            navigation: ["m-navigate-", "m-object-query-"],
            read_delivery: ["m-read-delivery-", "m-read-planning-"],
            snapshot_read: ["m-snapshot-read-"],
            temporal_read: ["m-temporal-read-"],
            temporal_write: ["m-temporal-write-"],
            unit_work_below_050: [
                "m-unit-work-00", "m-unit-work-01", "m-unit-work-02", "m-unit-work-03",
                "m-unit-work-04",
            ],
            unit_work_from_050: [
                "m-unit-work-05", "m-unit-work-06", "m-unit-work-07", "m-unit-work-08",
                "m-unit-work-09",
            ],
            unit_work_from_100: ["m-unit-work-1"],
            value_object: ["m-value-object-"],
            writes: [
                "m-auto-retry-", "m-document-codec-", "m-edit-", "m-execution-0",
                "m-execution-authority-", "m-execution-lifecycle-",
            ],
        }
    };
}
pub(crate) use with_shards;
