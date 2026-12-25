//! Inheritance Mapping: each family's analysis and Rule Set, the facet an
//! accepted model keeps of it, and the rules a write to a family member
//! meets.

mod facet;
mod families;
mod selection;
mod writes;

pub use facet::WIRE_TYPE_KEY;
pub(crate) use facet::{InheritanceFacet, Placement, compile};
#[cfg(test)]
pub(crate) use families::InheritanceCode;
pub(crate) use families::{Families, TableGroup, families, validate};
pub use selection::SubtypeSelection;
pub(crate) use selection::{
    ConcreteSelection, Narrowing, ResolvedSelection, covering, identities, resolve,
};
pub(crate) use writes::judge_write;
