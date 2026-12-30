//! The fields the framework owns, which a Typed snapshot stores beside each
//! struct.

use parallax_core::{
    EntityMetadata, EntityRow, Error, FieldPosition, TemporalIntervals, Value, Version,
};

use crate::read::{FieldWriter, NeedsValidTime, ValidTimeSelected};
use crate::write::{NeedsValidFrom, ValidFromStated};

mod sealed {
    pub trait Sealed {}
}

/// The values of an entity's framework-owned fields: its explicit version,
/// or its milestone's intervals.
#[doc(hidden)]
pub trait FrameworkOwned: sealed::Sealed + Send + Sync + Sized + 'static {
    /// The Valid-Time state a query of the entity starts in: one that needs
    /// a selection where the entity is bitemporal.
    type Selection;

    /// The state a request stating its own Valid-Time start begins in, an
    /// insertion's or a stated target's: one that needs that start where
    /// the entity is bitemporal.
    type ValidFromState;

    /// The values `entity`'s framework-owned fields hold in a row:
    /// `value` reads a field's, and `intervals` are the milestone's where
    /// the entity has an As-Of Axis and the row is a stored milestone's.
    ///
    /// # Errors
    ///
    /// The first error `value` answers.
    fn of(
        entity: EntityMetadata<'_>,
        value: impl FnMut(FieldPosition) -> Result<Value, Error>,
        intervals: Option<TemporalIntervals>,
    ) -> Result<Self, Error>;

    /// `writer` holding the values beside its struct's fields.
    fn write<'m>(&self, writer: FieldWriter<'m>) -> FieldWriter<'m>;
}

/// The values the framework-owned fields of `row`, a row of `entity`, hold.
pub(crate) fn framework_owned<F: FrameworkOwned>(
    entity: EntityMetadata<'_>,
    row: &EntityRow,
) -> Result<F, Error> {
    F::of(
        entity,
        |field| Ok(row.scalar(field).cloned().unwrap_or(Value::Null)),
        row.intervals().copied(),
    )
}

/// The intervals an object's milestone holds where its entity has a
/// Transaction-Time axis, which every temporal entity has.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "this method reads, selects, states or ends a milestone, and the entity is not \
               temporal",
    label = "an entity without `temporality = transaction_time` or `bitemporal`",
    note = "an entity declares its temporality in its header: `temporality = bitemporal`"
)]
pub trait Temporal: FrameworkOwned {
    /// The stored milestone's intervals; none for an object this attempt
    /// inserted, which no flush writes into.
    fn intervals(&self) -> Option<&TemporalIntervals>;
}

/// The framework-owned values of an entity with no As-Of Axis.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`delete` removes a non-temporal object's row, and this entity is temporal",
    label = "an entity with `temporality = transaction_time` or `bitemporal`",
    note = "a temporal object keeps its history: `terminate` ends its current milestone"
)]
pub trait Nontemporal: FrameworkOwned {}

impl Nontemporal for UnversionedNontemporal {}

impl Nontemporal for ExplicitVersion {}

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

/// A nontemporal entity with no framework-owned field.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct UnversionedNontemporal;

impl sealed::Sealed for UnversionedNontemporal {}

impl FrameworkOwned for UnversionedNontemporal {
    type Selection = ValidTimeSelected;
    type ValidFromState = ValidFromStated;

    fn of(
        _: EntityMetadata<'_>,
        _: impl FnMut(FieldPosition) -> Result<Value, Error>,
        _: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        Ok(Self)
    }

    fn write<'m>(&self, writer: FieldWriter<'m>) -> FieldWriter<'m> {
        writer
    }
}

/// An explicitly versioned entity's version field, as its declared width
/// stores it.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ExplicitVersion(Value);

impl sealed::Sealed for ExplicitVersion {}

impl FrameworkOwned for ExplicitVersion {
    type Selection = ValidTimeSelected;
    type ValidFromState = ValidFromStated;

    fn of(
        entity: EntityMetadata<'_>,
        mut value: impl FnMut(FieldPosition) -> Result<Value, Error>,
        _: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        #[expect(
            clippy::expect_used,
            reason = "the derive names this type for a version"
        )]
        let version = entity
            .version_field()
            .expect("the entity declares a version");
        value(version).map(Self)
    }

    fn write<'m>(&self, writer: FieldWriter<'m>) -> FieldWriter<'m> {
        writer.owning(Some(&self.0), None)
    }
}

impl Versioned for ExplicitVersion {
    fn version(&self) -> Version {
        Version::of(&self.0).unwrap_or_else(|| unreachable!())
    }
}

/// A stored milestone's Transaction-Time interval, which an inserted
/// object holds none of.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct TransactionTimeIntervals(Option<TemporalIntervals>);

/// A stored milestone's Transaction-Time and Valid-Time intervals, which an
/// inserted object holds none of.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct BitemporalIntervals(Option<TemporalIntervals>);

impl sealed::Sealed for TransactionTimeIntervals {}

impl FrameworkOwned for TransactionTimeIntervals {
    type Selection = ValidTimeSelected;
    type ValidFromState = ValidFromStated;

    fn of(
        _: EntityMetadata<'_>,
        _: impl FnMut(FieldPosition) -> Result<Value, Error>,
        intervals: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        Ok(Self(intervals))
    }

    fn write<'m>(&self, writer: FieldWriter<'m>) -> FieldWriter<'m> {
        writer.owning(None, self.0)
    }
}

impl Temporal for TransactionTimeIntervals {
    fn intervals(&self) -> Option<&TemporalIntervals> {
        self.0.as_ref()
    }
}

impl sealed::Sealed for BitemporalIntervals {}

impl FrameworkOwned for BitemporalIntervals {
    type Selection = NeedsValidTime;
    type ValidFromState = NeedsValidFrom;

    fn of(
        _: EntityMetadata<'_>,
        _: impl FnMut(FieldPosition) -> Result<Value, Error>,
        intervals: Option<TemporalIntervals>,
    ) -> Result<Self, Error> {
        Ok(Self(intervals))
    }

    fn write<'m>(&self, writer: FieldWriter<'m>) -> FieldWriter<'m> {
        writer.owning(None, self.0)
    }
}

impl Temporal for BitemporalIntervals {
    fn intervals(&self) -> Option<&TemporalIntervals> {
        self.0.as_ref()
    }
}

impl Bitemporal for BitemporalIntervals {}
