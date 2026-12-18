//! A temporality and the As-Of Axes it derives, each with its two endpoint
//! attributes over framework-fixed columns.

use std::borrow::Cow;

use super::declaration::AttributeDeclaration;
use crate::value::NeutralType;

/// An entity family's temporal profile: which As-Of Axes it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Temporality {
    #[default]
    Nontemporal,
    TransactionTime,
    Bitemporal,
}

/// The dimension of an As-Of Axis. Valid Time orders before Transaction Time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TemporalDimension {
    ValidTime,
    TransactionTime,
}

/// An endpoint's canonical field name over its column. The columns are fixed
/// rather than defaulted: `default_column("txStart")` is `tx_start`, not `in_z`.
struct Endpoint {
    name: &'static str,
    column: &'static str,
}

impl Temporality {
    /// The dimensions the profile derives an axis for, in canonical order.
    #[must_use]
    pub const fn dimensions(self) -> &'static [TemporalDimension] {
        match self {
            Self::Nontemporal => &[],
            Self::TransactionTime => &[TemporalDimension::TransactionTime],
            Self::Bitemporal => &[
                TemporalDimension::ValidTime,
                TemporalDimension::TransactionTime,
            ],
        }
    }

    /// Whether `name` is the name of an endpoint the profile derives.
    #[must_use]
    pub fn derives_endpoint(self, name: &str) -> bool {
        TemporalDimension::reserving(name)
            .is_some_and(|dimension| self.dimensions().contains(&dimension))
    }
}

impl TemporalDimension {
    /// Both dimensions, in canonical order.
    pub(crate) const ALL: [Self; 2] = [Self::ValidTime, Self::TransactionTime];

    /// The axis's start and end attributes.
    pub(crate) fn endpoint_attributes(self) -> [AttributeDeclaration; 2] {
        [self.start(), self.end()].map(|endpoint| {
            AttributeDeclaration::new(
                endpoint.name,
                NeutralType::Timestamp,
                Some(Cow::Borrowed(endpoint.column)),
            )
        })
    }

    const fn start(self) -> Endpoint {
        match self {
            Self::ValidTime => Endpoint {
                name: "validStart",
                column: "from_z",
            },
            Self::TransactionTime => Endpoint {
                name: "txStart",
                column: "in_z",
            },
        }
    }

    const fn end(self) -> Endpoint {
        match self {
            Self::ValidTime => Endpoint {
                name: "validEnd",
                column: "thru_z",
            },
            Self::TransactionTime => Endpoint {
                name: "txEnd",
                column: "out_z",
            },
        }
    }

    /// The dimension whose start or end bears `name`, if any.
    pub(crate) fn reserving(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|dimension| dimension.start().name == name || dimension.end().name == name)
    }
}
