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
    /// The value as its value space holds it, with a float's zero positive,
    /// or `None` for a float that is not finite, which no value space holds.
    pub(crate) fn admitted(self) -> Option<Self> {
        match self {
            Self::Float32(float) => {
                float
                    .is_finite()
                    .then_some(Self::Float32(if float == 0.0 { 0.0 } else { float }))
            }
            Self::Float64(float) => {
                float
                    .is_finite()
                    .then_some(Self::Float64(if float == 0.0 { 0.0 } else { float }))
            }
            value => Some(value),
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

impl FromIterator<Option<Value>> for EntityRow {
    fn from_iter<I: IntoIterator<Item = Option<Value>>>(values: I) -> Self {
        Self(values.into_iter().collect())
    }
}
