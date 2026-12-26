//! The Typed calls of the cases, one table for each group of cases that asks
//! the same of the API.

use parallax::Timestamp;

pub mod account;
pub mod balance;
pub mod identifiers;
pub mod note;
pub mod orders;
pub mod pass;
pub mod position;
pub mod scalars;

fn instant(at: &str) -> Timestamp {
    at.parse().unwrap()
}
