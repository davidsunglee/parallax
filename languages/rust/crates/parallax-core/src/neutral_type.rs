/// A member's declared type: core's closed Neutral Type algebra, less the
/// storage-only `Json` that no member declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NeutralType {
    Boolean,
    Int32,
    Int64,
    Float32,
    Float64,
    Numeric(NumericParameters),
    String,
    Bytes,
    Date,
    Time,
    Timestamp,
    Uuid,
}

/// The parameters of a `Numeric` type, which hold `precision >= 1` and
/// `scale <= precision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NumericParameters {
    precision: u32,
    scale: u32,
}

impl NeutralType {
    /// The `Numeric(precision, scale)` type, or `None` outside core's bounds.
    #[must_use]
    pub const fn numeric(precision: u32, scale: u32) -> Option<Self> {
        if precision >= 1 && scale <= precision {
            Some(Self::Numeric(NumericParameters { precision, scale }))
        } else {
            None
        }
    }
}

impl NumericParameters {
    #[must_use]
    pub const fn precision(self) -> u32 {
        self.precision
    }

    #[must_use]
    pub const fn scale(self) -> u32 {
        self.scale
    }
}
