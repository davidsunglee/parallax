use crate::model::MemberPosition;
use crate::neutral_type::NeutralType;

/// A managed value: core's carrier for one cell or one bind at the database
/// port.
///
/// The declaration that reads or writes a value names its Neutral Type, and
/// that declaration is the authority: the variant never decides the type.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    Int32(i32),
    Int64(i64),
    Float32(f32),
    Float64(f64),
    String(String),
}

impl Value {
    /// The value with a float's zero positive: the one value its value
    /// space holds for both of the zeros a float can carry.
    #[must_use]
    pub fn canonical(self) -> Self {
        match self {
            Self::Float32(float) => Self::Float32(if float == 0.0 { 0.0 } else { float }),
            Self::Float64(float) => Self::Float64(if float == 0.0 { 0.0 } else { float }),
            value => value,
        }
    }

    /// The value as its value space holds it, with a float's zero positive,
    /// or `None` for a float that is not finite, which no value space holds.
    pub(crate) fn admitted(self) -> Option<Self> {
        let finite = match &self {
            Self::Float32(float) => float.is_finite(),
            Self::Float64(float) => float.is_finite(),
            _ => true,
        };
        finite.then(|| self.canonical())
    }

    /// Whether the value is a member of `neutral_type`'s value space: core's
    /// managed membership, which no null and no float that is not finite
    /// passes.
    pub(crate) fn matches(&self, neutral_type: NeutralType) -> bool {
        match (self, neutral_type) {
            (Self::Boolean(_), NeutralType::Boolean)
            | (Self::Int32(_), NeutralType::Int32)
            | (Self::Int64(_), NeutralType::Int64)
            | (Self::String(_), NeutralType::String) => true,
            (Self::Float32(float), NeutralType::Float32) => float.is_finite(),
            (Self::Float64(float), NeutralType::Float64) => float.is_finite(),
            _ => false,
        }
    }
}

macro_rules! values_from {
    ($($from:ty => $variant:ident),* $(,)?) => {
        $(
            impl From<$from> for Value {
                fn from(value: $from) -> Self {
                    Self::$variant(value.into())
                }
            }
        )*
    };
}

values_from! {
    bool => Boolean,
    i32 => Int32,
    i64 => Int64,
    f32 => Float32,
    f64 => Float64,
    String => String,
    &str => String,
}

/// One entity's data in member order, each member present or absent: a read
/// row has every member present.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityRow(Box<[Option<Value>]>);

impl EntityRow {
    /// Every member's value, absent ones as `None`, in member order.
    pub fn values(&self) -> impl ExactSizeIterator<Item = Option<&Value>> {
        self.0.iter().map(Option::as_ref)
    }
}

impl EntityRow {
    /// A row of `members` members, none of them present.
    pub(crate) fn absent(members: usize) -> Self {
        Self(vec![None; members].into())
    }

    pub(crate) fn get(&self, member: MemberPosition) -> Option<&Value> {
        self.0.get(member.index()).and_then(Option::as_ref)
    }

    /// Each present member and its value, in member order.
    pub(crate) fn present(&self) -> impl Iterator<Item = (MemberPosition, &Value)> {
        self.0.iter().enumerate().filter_map(|(position, value)| {
            value
                .as_ref()
                .map(|value| (MemberPosition::new(position), value))
        })
    }

    /// This row with `member` present, holding `value`.
    pub(crate) fn with(mut self, member: MemberPosition, value: Value) -> Self {
        self.0[member.index()] = Some(value);
        self
    }

    /// Gives every member `over` holds present the value `over` holds.
    pub(crate) fn overlay(&mut self, over: Self) {
        self.0
            .iter_mut()
            .zip(over.0)
            .filter(|(_, over)| over.is_some())
            .for_each(|(under, over)| *under = over);
    }

    /// This row with every member `over` holds present taking its value
    /// from `over`.
    pub(crate) fn overlaid(mut self, over: Self) -> Self {
        self.overlay(over);
        self
    }
}

impl FromIterator<Option<Value>> for EntityRow {
    fn from_iter<I: IntoIterator<Item = Option<Value>>>(values: I) -> Self {
        Self(values.into_iter().collect())
    }
}
