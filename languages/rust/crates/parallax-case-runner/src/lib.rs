//! The compatibility case format (`core/spec/m-case-format.md`): a case file
//! read, set up on a database or a stand-in, and performed through the shipped
//! Wire API. No production crate depends on it.

pub mod case;
pub mod case_schema;
pub mod claim;
pub mod corpus;
mod wire;

/// The lanes a modeled case runs on, one per case shape.
// A file loaded through `#[path]` looks for its child modules beside itself, so
// each file here declares its private tests by path too.
#[path = "."]
pub mod lanes {
    #[path = "set_up/clock.rs"]
    mod clock;
    #[path = "perform/conflict.rs"]
    mod conflict;
    #[path = "set_up/fixtures.rs"]
    mod fixtures;
    #[path = "set_up/given.rs"]
    mod given;
    #[path = "lanes/lifecycle_observation.rs"]
    mod lifecycle_observation;
    #[path = "set_up/options.rs"]
    mod options;
    #[path = "lanes/reads.rs"]
    mod reads;
    #[path = "lanes.rs"]
    mod runner;
    #[path = "lanes/scenario.rs"]
    mod scenario;
    #[path = "perform/sessions.rs"]
    mod sessions;
    #[path = "set_up/standin.rs"]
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
