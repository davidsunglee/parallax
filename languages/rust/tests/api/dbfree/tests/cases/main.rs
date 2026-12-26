//! Each pair the suite runs, held to its case without a database: the structs
//! mirror the case's model, and the query is the case's Object Query.

#[path = "../../../cases/registry.rs"]
mod registry;

use std::process::ExitCode;

fn main() -> ExitCode {
    registry::run(|case, calls| Ok(case.check_calls(calls)?))
}
