//! The compatibility case format (`core/spec/m-case-format.md`): a case file
//! read, set up on a database or a stand-in, performed once through the
//! shipped API in either form, and graded on what performing it observed. No
//! production crate depends on it.

pub mod api_calls;
pub mod case;
pub mod case_schema;
pub mod claim;
pub mod corpus;
pub mod grade;
mod json;
pub mod lanes;
pub mod observations;
pub mod perform;
pub mod set_up;
mod wire;
