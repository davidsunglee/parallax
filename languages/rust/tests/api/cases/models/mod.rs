//! The corpus models the suite reads and writes through structs, each declared
//! as an application would.

pub mod account;
pub mod animal;
pub mod balance;
pub mod buffered_sequence;
pub mod contact;
pub mod customer;
pub mod document_codec;
pub mod event;
pub mod identifier_tpcs_document;
pub mod identifier_tph_document;
pub mod identifier_types;
pub mod instrument;
pub mod note;
pub mod orders;
pub mod pass;
pub mod position;
pub mod predicate_collections;
pub mod predicate_traversal;
pub mod scalar_collection_lifecycle;
pub mod scalar_collections;
pub mod scalars;
pub mod shared_local_name;
pub mod shipment;
pub mod stream_coordinates;
pub mod temporal_authored_index;
pub mod unchanged_milestone;
pub mod writable_scalars;
