//! Inheritance Mapping: each family's analysis and Rule Set, the facet an
//! accepted model keeps of it, and the rules a write to a family member
//! meets.

mod facet;
mod families;
mod writes;

pub use facet::WIRE_TYPE_KEY;
pub(crate) use facet::{InheritanceFacet, Placement, compile};
#[cfg(test)]
pub(crate) use families::InheritanceCode;
pub(crate) use families::{Families, TableGroup, families, validate};
pub(crate) use writes::judge_write;
