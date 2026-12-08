use std::cmp::Ordering;
use std::fmt;
use std::marker::PhantomData;

use super::identity::{EntityIdentity, Name};
use super::temporal::TemporalDimension;

/// One reason formation refused a model.
///
/// Two issues are equal when their code, location and related locations are,
/// and they order by location, then code, then related locations. The message
/// takes part in neither.
#[derive(Debug, Clone)]
pub struct ModelIssue {
    code: &'static str,
    location: ModelLocation,
    related: Vec<ModelLocation>,
    message: String,
}

/// The model element an issue is about. A value object occurrence is
/// addressed by its path of occurrence names from the entity, and one of its
/// attributes by that path and the attribute's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelLocation {
    Entity(EntityIdentity),
    Attribute(EntityIdentity, Name),
    Relationship(EntityIdentity, Name),
    ValueObject(EntityIdentity, Vec<Name>),
    ValueObjectAttribute(EntityIdentity, Vec<Name>, Name),
    AsOfAxis(EntityIdentity, TemporalDimension),
    Index(EntityIdentity, Name),
}

/// A code that one issue owner emits.
pub(crate) trait IssueCode: Copy {
    fn code(self) -> &'static str;
}

/// An issue owner's code enum: each variant beside the code core's manifest
/// spells for it, and, for the vocabulary test, the list of every code.
macro_rules! issue_codes {
    ($(#[$meta:meta])* $vis:vis enum $name:ident { $($variant:ident => $code:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy)]
        $vis enum $name {
            $($variant),*
        }

        impl $crate::model::IssueCode for $name {
            fn code(self) -> &'static str {
                match self {
                    $(Self::$variant => $code),*
                }
            }
        }

        #[cfg(test)]
        impl $name {
            pub(crate) const CODES: &[&str] = &[$($code),*];
        }
    };
}

pub(crate) use issue_codes;

/// An issue whose code belongs to the owner `C`.
#[derive(Debug)]
pub(crate) struct Issue<C>(ModelIssue, PhantomData<C>);

impl<C: IssueCode> Issue<C> {
    pub(crate) fn new(
        code: C,
        location: ModelLocation,
        related: Vec<ModelLocation>,
        message: String,
    ) -> Self {
        Self(
            ModelIssue {
                code: code.code(),
                location,
                related,
                message,
            },
            PhantomData,
        )
    }

    pub(crate) fn into_model_issue(self) -> ModelIssue {
        self.0
    }
}

impl ModelIssue {
    /// The issue code, as core's manifest spells it.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    #[must_use]
    pub fn location(&self) -> &ModelLocation {
        &self.location
    }

    #[must_use]
    pub fn related(&self) -> &[ModelLocation] {
        &self.related
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl PartialEq for ModelIssue {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for ModelIssue {}

impl PartialOrd for ModelIssue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ModelIssue {
    fn cmp(&self, other: &Self) -> Ordering {
        (&self.location, self.code, &self.related).cmp(&(
            &other.location,
            other.code,
            &other.related,
        ))
    }
}

impl fmt::Display for ModelIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}  {}  {}",
            self.location, self.code, self.message
        )
    }
}

impl ModelLocation {
    fn entity(&self) -> &EntityIdentity {
        match self {
            Self::Entity(entity)
            | Self::Attribute(entity, _)
            | Self::Relationship(entity, _)
            | Self::ValueObject(entity, _)
            | Self::ValueObjectAttribute(entity, ..)
            | Self::AsOfAxis(entity, _)
            | Self::Index(entity, _) => entity,
        }
    }

    /// The fixed rank of the location's kind within its entity.
    fn rank(&self) -> u8 {
        match self {
            Self::Entity(_) => 0,
            Self::Attribute(..) => 1,
            Self::Relationship(..) => 2,
            Self::ValueObject(..) => 3,
            Self::ValueObjectAttribute(..) => 4,
            Self::AsOfAxis(..) => 5,
            Self::Index(..) => 6,
        }
    }

    /// The occurrence path of a value object location; empty for any other.
    fn path(&self) -> &[Name] {
        match self {
            Self::ValueObject(_, path) | Self::ValueObjectAttribute(_, path, _) => path,
            _ => &[],
        }
    }

    fn member(&self) -> Option<&str> {
        match self {
            Self::Entity(_) | Self::ValueObject(..) | Self::AsOfAxis(..) => None,
            Self::Attribute(_, name)
            | Self::Relationship(_, name)
            | Self::ValueObjectAttribute(_, _, name)
            | Self::Index(_, name) => Some(name),
        }
    }

    fn dimension(&self) -> Option<TemporalDimension> {
        match self {
            Self::AsOfAxis(_, dimension) => Some(*dimension),
            _ => None,
        }
    }
}

impl PartialOrd for ModelLocation {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ModelLocation {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.entity(),
            self.rank(),
            self.path(),
            self.member(),
            self.dimension(),
        )
            .cmp(&(
                other.entity(),
                other.rank(),
                other.path(),
                other.member(),
                other.dimension(),
            ))
    }
}

impl fmt::Display for ModelLocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path().iter().map(|segment| format!(".{segment}"));
        let qualified = format!("{}{}", self.entity(), path.collect::<String>());
        match (self.member(), self.dimension()) {
            (Some(member), _) => write!(formatter, "{qualified}.{member}"),
            (None, Some(TemporalDimension::ValidTime)) => {
                write!(formatter, "{} valid-time axis", self.entity())
            }
            (None, Some(TemporalDimension::TransactionTime)) => {
                write!(formatter, "{} transaction-time axis", self.entity())
            }
            (None, None) => formatter.write_str(&qualified),
        }
    }
}
