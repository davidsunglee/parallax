/// A member's declared type: core's closed Neutral Type algebra, less the
/// storage-only `Json` that no member declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NeutralType {
    Boolean,
    Int32,
    Int64,
    Float32,
    Float64,
    Numeric(Numeric),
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
pub struct Numeric {
    precision: u32,
    scale: u32,
}

impl NeutralType {
    /// The `Numeric(precision, scale)` type, or `None` outside core's bounds.
    #[must_use]
    pub const fn numeric(precision: u32, scale: u32) -> Option<Self> {
        if precision >= 1 && scale <= precision {
            Some(Self::Numeric(Numeric { precision, scale }))
        } else {
            None
        }
    }
}

impl Numeric {
    #[must_use]
    pub const fn precision(self) -> u32 {
        self.precision
    }

    #[must_use]
    pub const fn scale(self) -> u32 {
        self.scale
    }
}

#[cfg(test)]
mod tests {
    use super::{NeutralType, Numeric};

    #[test]
    fn numeric_holds_core_bounds() {
        let numeric = Numeric {
            precision: 18,
            scale: 2,
        };
        assert_eq!(
            NeutralType::numeric(18, 2),
            Some(NeutralType::Numeric(numeric))
        );
        assert_eq!((numeric.precision(), numeric.scale()), (18, 2));
        assert!(NeutralType::numeric(1, 1).is_some());
        assert_eq!(NeutralType::numeric(0, 0), None);
        assert_eq!(NeutralType::numeric(2, 5), None);
    }
}
