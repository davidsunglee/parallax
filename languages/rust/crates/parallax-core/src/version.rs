//! The version of an explicitly versioned object.

use std::fmt;
use std::str::FromStr;

use crate::neutral_type::NeutralType;
use crate::value::Value;

/// The version an explicitly versioned object's read observed, whatever the
/// width its model declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(i64);

impl Version {
    /// The version an insertion opens every versioned row at.
    pub(crate) const INITIAL: Self = Self(1);

    /// The version a version member's value states.
    #[doc(hidden)]
    #[must_use]
    pub fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Int32(version) => Some(Self(i64::from(*version))),
            Value::Int64(version) => Some(Self(*version)),
            _ => None,
        }
    }

    /// The value a version member of `neutral_type`, `Int32` or `Int64`,
    /// stores for this version, if its width holds it.
    pub(crate) fn value(self, neutral_type: NeutralType) -> Option<Value> {
        if neutral_type == NeutralType::Int32 {
            i32::try_from(self.0).ok().map(Value::Int32)
        } else {
            Some(Value::Int64(self.0))
        }
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }

    /// The version an update of a row at this version stores, if one is
    /// greater.
    pub(crate) fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for Version {
    type Err = std::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.0)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        i64::deserialize(deserializer).map(Self)
    }
}
