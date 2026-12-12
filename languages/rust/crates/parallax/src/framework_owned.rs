//! The members the framework owns, which a Typed snapshot stores beside each
//! struct.

use parallax_core::{EntityMetadata, Error, MemberPosition, Value, Version};

mod sealed {
    pub trait Sealed {}
}

/// The values of an entity's framework-owned members, which stand among
/// its struct's fields in member order.
#[doc(hidden)]
pub trait FrameworkOwned: sealed::Sealed + Send + Sync + Sized + 'static {
    /// The values `entity`'s framework-owned members hold, each as `value`
    /// reads the member at its position.
    ///
    /// # Errors
    ///
    /// The first error `value` answers.
    fn of(
        entity: EntityMetadata<'_>,
        value: impl FnMut(MemberPosition) -> Result<Value, Error>,
    ) -> Result<Self, Error>;

    /// Each framework-owned member's value, in member order.
    fn values(&self) -> &[Value];
}

/// An entity with no framework-owned member.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Unversioned;

impl sealed::Sealed for Unversioned {}

impl FrameworkOwned for Unversioned {
    fn of(
        _: EntityMetadata<'_>,
        _: impl FnMut(MemberPosition) -> Result<Value, Error>,
    ) -> Result<Self, Error> {
        Ok(Self)
    }

    fn values(&self) -> &[Value] {
        &[]
    }
}

/// An explicitly versioned entity's version member, as its declared width
/// stores it.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ExplicitVersion(Value);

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

impl Versioned for ExplicitVersion {
    fn version(&self) -> Version {
        Version::of(&self.0).unwrap_or_else(|| unreachable!())
    }
}

impl sealed::Sealed for ExplicitVersion {}

impl FrameworkOwned for ExplicitVersion {
    fn of(
        entity: EntityMetadata<'_>,
        mut value: impl FnMut(MemberPosition) -> Result<Value, Error>,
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

    fn values(&self) -> &[Value] {
        std::slice::from_ref(&self.0)
    }
}
