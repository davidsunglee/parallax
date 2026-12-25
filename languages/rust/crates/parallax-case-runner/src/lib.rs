//! The compatibility case format (`core/spec/m-case-format.md`): a case file
//! read, set up on a database or a stand-in, and performed through the shipped
//! Wire API. No production crate depends on it.

#[path = "../../parallax-conformance/src/case.rs"]
pub mod case;
pub mod case_schema;
#[path = "../../parallax-conformance/src/claim.rs"]
pub mod claim;
#[path = "../../parallax-conformance/src/corpus.rs"]
pub mod corpus;
#[path = "../../parallax-conformance/src/wire.rs"]
mod wire;

/// The lanes a modeled case runs on, one per case shape.
// A file loaded through `#[path]` looks for its child modules beside itself, so
// each file here declares its private tests by path too.
#[path = "../../parallax-conformance/src"]
pub mod lanes {
    #[path = "lanes/clock.rs"]
    mod clock;
    #[path = "lanes/conflict.rs"]
    mod conflict;
    #[path = "lanes/fixtures.rs"]
    mod fixtures;
    #[path = "lanes/given.rs"]
    mod given;
    #[path = "lanes/lifecycle_observation.rs"]
    mod lifecycle_observation;
    #[path = "lanes/options.rs"]
    mod options;
    #[path = "lanes/reads.rs"]
    mod reads;
    #[path = "lanes.rs"]
    mod runner;
    #[path = "lanes/scenario.rs"]
    mod scenario;
    #[path = "lanes/sessions.rs"]
    mod sessions;
    #[path = "lanes/standin.rs"]
    mod standin;
    #[path = "lanes/writes.rs"]
    mod writes;

    use lifecycle_observation::{Call, Purpose};
    use runner::{Context, Store, concrete_of, count, object, query, reaches_many};
    pub use runner::{
        Emission, Failure, Ran, compile, rejected_query, rejected_write, replay, run,
    };
    #[cfg(test)]
    use runner::{drive, lane, offline, refusing};
}
