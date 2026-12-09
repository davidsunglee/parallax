//! The members the framework owns, which a Typed snapshot stores beside each
//! struct.

use parallax_core::{EntityMetadata, EntityRow, Error, Value, Version};

use crate::read::{MemberReader, MemberWriter};

mod sealed {
    pub trait Sealed {}
}

/// The values of an entity's framework-owned members, which follow its
/// struct's fields in member order.
#[doc(hidden)]
pub trait FrameworkOwned: sealed::Sealed + Send + Sync + Sized + 'static {
    /// The values the reader holds after a struct's fields.
    fn read(reader: &mut MemberReader<'_>) -> Result<Self, Error>;

    /// Writes each value after a struct's fields.
    fn write(&self, writer: &mut MemberWriter);

    /// The values an insertion opened `row` with.
    fn opened(entity: EntityMetadata<'_>, row: &EntityRow) -> Self;
}

/// An entity with no framework-owned member.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Unversioned;

impl sealed::Sealed for Unversioned {}

impl FrameworkOwned for Unversioned {
    fn read(_: &mut MemberReader<'_>) -> Result<Self, Error> {
        Ok(Self)
    }

    fn write(&self, _: &mut MemberWriter) {}

    fn opened(_: EntityMetadata<'_>, _: &EntityRow) -> Self {
        Self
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
    message = "`version()` reads an explicit version, and this entity's header declares none",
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
    fn read(reader: &mut MemberReader<'_>) -> Result<Self, Error> {
        reader.value().map(Self)
    }

    fn write(&self, writer: &mut MemberWriter) {
        writer.put(self.0.clone());
    }

    fn opened(entity: EntityMetadata<'_>, row: &EntityRow) -> Self {
        let version = entity
            .attributes()
            .position(|attribute| attribute.optimistic_locking())
            .and_then(|version| row.values().nth(version).flatten().cloned());
        Self(version.unwrap_or_else(|| unreachable!("an opened row holds its version")))
    }
}
