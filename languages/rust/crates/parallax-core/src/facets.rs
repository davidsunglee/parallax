//! The facets formation compiles once a model is accepted, which an accepted
//! model's cursors read.

use crate::concurrency::ConcurrencyFacet;
use crate::inheritance::InheritanceFacet;
use crate::relationship::RelationshipFacet;
use crate::storage_layout::StorageLayoutFacet;

/// Public only so that the accepted stage can name it; the module is private.
#[derive(Debug)]
pub struct Facets {
    pub(crate) layout: StorageLayoutFacet,
    pub(crate) concurrency: ConcurrencyFacet,
    pub(crate) relationship: RelationshipFacet,
    pub(crate) inheritance: InheritanceFacet,
}
