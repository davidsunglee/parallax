//! The members the framework owns, which a Typed snapshot stores beside each
//! struct.

use parallax_core::{EntityMetadata, Error, MemberPosition, TemporalIntervals, Value, Version};

use crate::read::{MemberWriter, ValidTimeSelected, ValidTimeUnselected};

mod sealed {
    pub trait Sealed {}
}

/// The values of an entity's framework-owned members: its explicit version,
/// or its milestone's intervals.
#[doc(hidden)]
pub trait FrameworkOwned: sealed::Sealed + Send + Sync + Sized + 'static {
    /// The Valid-Time state a query of the entity starts in: unselected
    /// where the entity is bitemporal.
    type Selection;

    /// The values `entity`'s framework-owned members hold in a row:
    /// `value` reads a member's, and `intervals` are the milestone's where
    /// the entity has an As-Of Axis.
    ///
    /// # Errors
    ///
    /// The first error `value` answers.
    fn of(
        entity: EntityMetadata<'_>,
        value: impl FnMut(MemberPosition) -> Result<Value, Error>,
        intervals: Option<TemporalIntervals>,
    ) -> Result<Self, Error>;

    /// `writer` holding the values beside its struct's fields.
    fn write<'m>(&self, writer: MemberWriter<'m>) -> MemberWriter<'m>;
}

/// The intervals an object's milestone holds where its entity has a
/// Transaction-Time axis, which every temporal entity has.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "this method reads or selects a milestone, and the entity is not temporal",
    label = "an entity without `temporality = transaction_time` or `bitemporal`",
    note = "an entity declares its temporality in its header: `temporality = bitemporal`"
)]
pub trait Temporal: FrameworkOwned {
    fn intervals(&self) -> &TemporalIntervals;
}

/// Temporal framework-owned values that hold a Valid-Time interval.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "this method reads or selects Valid Time, and the entity is not bitemporal",
    label = "an entity without `temporality = bitemporal`",
    note = "an entity declares Valid Time in its header: `temporality = bitemporal`"
)]
pub trait Bitemporal: Temporal {}

/// Framework-owned values that hold an explicit version.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`version()` and `if_version` read an explicit version, and this entity's header \
               declares none",
    label = "an entity without `optimistic_locking(..)`",
    note = "an entity declares its version in its header: `optimistic_locking(version: i64)`"
)]
pub trait Versioned: FrameworkOwned {
    fn version(&self) -> Version;
}

/// A nontemporal entity with no framework-owned member.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct UnversionedNontemporal;

impl sealed::Sealed for UnversionedNontemporal {}

impl FrameworkOwned for UnversionedNontemporal {
    type Selection = ValidTimeSelected;

    fn of(
        _: EntityMetadata<'_>,
        _: impl FnMut(MemberPosition) -> Result<Value, Error>,
        _: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        Ok(Self)
    }

    fn write<'m>(&self, writer: MemberWriter<'m>) -> MemberWriter<'m> {
        writer
    }
}

/// An explicitly versioned entity's version member, as its declared width
/// stores it.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ExplicitVersion(Value);

impl sealed::Sealed for ExplicitVersion {}

impl FrameworkOwned for ExplicitVersion {
    type Selection = ValidTimeSelected;

    fn of(
        entity: EntityMetadata<'_>,
        mut value: impl FnMut(MemberPosition) -> Result<Value, Error>,
        _: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        #[expect(
            clippy::expect_used,
            reason = "the derive names this type for a version"
        )]
        let version = entity
            .version_member()
            .expect("the entity declares a version");
        value(version).map(Self)
    }

    fn write<'m>(&self, writer: MemberWriter<'m>) -> MemberWriter<'m> {
        writer.owning(Some(&self.0), None)
    }
}

impl Versioned for ExplicitVersion {
    fn version(&self) -> Version {
        Version::of(&self.0).unwrap_or_else(|| unreachable!())
    }
}

/// A milestone's Transaction-Time interval.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct TransactionTimeIntervals(TemporalIntervals);

/// A milestone's Transaction-Time and Valid-Time intervals.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct BitemporalIntervals(TemporalIntervals);

/// The intervals of a milestone of `entity`, which the derive names a
/// temporal flavour for.
fn held(entity: EntityMetadata<'_>, intervals: Option<TemporalIntervals>) -> TemporalIntervals {
    intervals.unwrap_or_else(|| unreachable!("{} has an As-Of Axis", entity.identity()))
}

impl sealed::Sealed for TransactionTimeIntervals {}

impl FrameworkOwned for TransactionTimeIntervals {
    type Selection = ValidTimeSelected;

    fn of(
        entity: EntityMetadata<'_>,
        _: impl FnMut(MemberPosition) -> Result<Value, Error>,
        intervals: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        Ok(Self(held(entity, intervals)))
    }

    fn write<'m>(&self, writer: MemberWriter<'m>) -> MemberWriter<'m> {
        writer.owning(None, Some(self.0))
    }
}

impl Temporal for TransactionTimeIntervals {
    fn intervals(&self) -> &TemporalIntervals {
        &self.0
    }
}

impl sealed::Sealed for BitemporalIntervals {}

impl FrameworkOwned for BitemporalIntervals {
    type Selection = ValidTimeUnselected;

    fn of(
        entity: EntityMetadata<'_>,
        _: impl FnMut(MemberPosition) -> Result<Value, Error>,
        intervals: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        Ok(Self(held(entity, intervals)))
    }

    fn write<'m>(&self, writer: MemberWriter<'m>) -> MemberWriter<'m> {
        writer.owning(None, Some(self.0))
    }
}

impl Temporal for BitemporalIntervals {
    fn intervals(&self) -> &TemporalIntervals {
        &self.0
    }
}

impl Bitemporal for BitemporalIntervals {}
