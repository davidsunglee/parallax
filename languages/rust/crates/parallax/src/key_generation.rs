//! The key generation an entity's key declares, which decides whether a
//! transaction allocates its keys ahead of their inserts.

use std::marker::PhantomData;

use crate::field_type::SequenceKeyFieldType;

mod sealed {
    pub trait Sealed {}
}

/// How an entity's key is allocated.
#[doc(hidden)]
pub trait KeyGeneration: sealed::Sealed + Send + Sync + 'static {}

/// A key the application assigns.
#[doc(hidden)]
#[derive(Debug)]
pub struct ApplicationAssigned;

impl sealed::Sealed for ApplicationAssigned {}

impl KeyGeneration for ApplicationAssigned {}

/// A key its key sequence allocates, of the key field's type `K`.
#[doc(hidden)]
#[derive(Debug)]
pub struct SequenceAllocated<K>(PhantomData<fn() -> K>);

impl<K: 'static> sealed::Sealed for SequenceAllocated<K> {}

impl<K: 'static> KeyGeneration for SequenceAllocated<K> {}

/// A key generation whose key sequence allocates keys of the type `Key`.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`next_key` allocates from a key sequence, and this entity's key declares none",
    label = "an entity whose key has no `key_sequence(..)`",
    note = "a key field declares its sequence: `#[parallax(primary_key, key_sequence(\"order_ids\"))]`"
)]
pub trait Sequenced: KeyGeneration {
    type Key: SequenceKeyFieldType;
}

impl<K: SequenceKeyFieldType + 'static> Sequenced for SequenceAllocated<K> {
    type Key = K;
}
