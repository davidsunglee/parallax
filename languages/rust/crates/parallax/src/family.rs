//! What an entity's place in its inheritance family decides about its
//! type: whether a write names it, and which entities it is.

use std::marker::PhantomData;

use parallax_core::{StatedRevision, Timestamp, Version};

use crate::entity::Entity;
use crate::field_type::KeyFieldType;
use crate::framework_owned::{FrameworkOwned, Temporal, Versioned};
use crate::snapshot::Node;
use crate::write::StatedTarget;

/// An entity whose rows a write names: one outside any inheritance family,
/// or a concrete subtype.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no concrete entity's struct, so no write names it",
    label = "an abstract entity, or no entity's struct",
    note = "an insertion, a replacement and a stated target each name a concrete subtype or an entity outside any family, and an insertion never takes a node or an inserted object"
)]
pub trait ConcreteEntity: Entity {}

/// An inheritance family's root, or one of its abstract subtypes: a
/// position a read may take but no write names.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an abstract entity of an inheritance family",
    label = "an entity a write names"
)]
pub trait AbstractEntity: Entity {
    /// The enum of the concrete subtypes `variants(..)` lists, each holding
    /// a node of its own struct.
    type Variant;

    /// The variant `node`'s object is: the node of its concrete subtype's
    /// struct; none for an object of a concrete the enum does not list.
    #[doc(hidden)]
    fn variant(node: &Node<Self>) -> Option<Self::Variant>;
}

/// `Self` lists the concrete subtype `C` in its `variants(..)`, which the
/// derive of `C`, or of an abstract subtype listing `C`, requires of its
/// parent.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not list `{C}` among its variants",
    label = "`{C}` is a concrete subtype at or below `{Self}`",
    note = "add `{C}` to `{Self}`'s `#[parallax(variants(..))]`"
)]
pub trait HasVariant<C: ConcreteEntity>: AbstractEntity {}

/// `Self` is a concrete subtype at or below `P`, which `P`'s
/// `variants(..)` may list.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a concrete subtype of `{P}`",
    label = "listed in `{P}`'s `variants(..)`",
    note = "`variants(..)` lists the concrete subtypes at or below an abstract entity"
)]
pub trait VariantOf<P: AbstractEntity>: ConcreteEntity + IsA<P> {}

impl<P: AbstractEntity, C: ConcreteEntity + IsA<P>> VariantOf<P> for C {}

/// Well formed when `P` lists `C` among its variants, so a derive that
/// names it refuses a concrete subtype its abstract parent omits.
#[doc(hidden)]
pub struct VariantListed<P: HasVariant<C>, C: ConcreteEntity>(PhantomData<(P, C)>);

/// Well formed when `C` is a concrete subtype at or below `P`, so a derive
/// that names it refuses a `variants(..)` entry that is not one.
#[doc(hidden)]
pub struct VariantEntry<P: AbstractEntity, C: VariantOf<P>>(PhantomData<(P, C)>);

/// `Self` is the entity `P` or one of its subtypes, at any depth, so a
/// value of `Self` reads as a `P`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not `{P}` or one of its subtypes",
    label = "not a `{P}`"
)]
pub trait IsA<P: Entity>: Entity {
    /// The `P` the value is.
    #[doc(hidden)]
    fn upcast(&self) -> &P;
}

impl<T: Entity> IsA<T> for T {
    fn upcast(&self) -> &T {
        self
    }
}

/// The stated targets of a concrete entity: by its explicit version, where
/// its header or its family root's declares one, and by its current
/// milestone's Transaction-Time start, where it is temporal. Every concrete
/// entity takes them from this trait.
pub trait StatedTargets: ConcreteEntity {
    /// The object whose key is `key`, under the `version` its caller last
    /// observed: a stated target, which a write takes in place of an object
    /// this transaction read.
    #[must_use]
    fn if_version(key: Self::Key, version: Version) -> StatedTarget<Self>
    where
        Self::FrameworkOwned: Versioned,
        Self::Key: KeyFieldType,
    {
        StatedTarget::typed(&key, StatedRevision::Version(version))
    }

    /// The temporal object whose key is `key`, under the Transaction-Time
    /// start `tx_start` its caller last observed its current milestone at,
    /// as [`Node::tx_start`] answers it: a stated target. A write of a
    /// bitemporal object states its `valid_from` before it is awaited, and
    /// the milestone its caller names is the one holding that instant.
    #[must_use]
    fn if_tx_start(
        key: Self::Key,
        tx_start: Timestamp,
    ) -> StatedTarget<Self, <Self::FrameworkOwned as FrameworkOwned>::ValidFromState>
    where
        Self::FrameworkOwned: Temporal,
        Self::Key: KeyFieldType,
    {
        StatedTarget::typed(&key, StatedRevision::TxStart(tx_start))
    }
}

impl<T: ConcreteEntity> StatedTargets for T {}
