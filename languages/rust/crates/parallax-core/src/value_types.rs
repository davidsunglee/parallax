//! Parallax's own scalar value types. Each holds exactly core's managed values
//! for its Neutral Type, prints m-wire's canonical spelling and parses the
//! spellings m-wire's `decodeWire` admits.

mod civil;
mod date;
mod error;
mod numeric;
mod spelling;
mod time;
mod timestamp;
mod uuid;

pub use self::uuid::Uuid;
pub use date::Date;
pub use error::ConversionError;
pub use numeric::Numeric;
pub(crate) use spelling::Refusal;
pub use time::Time;
pub use timestamp::Timestamp;

#[cfg(feature = "serde")]
mod text_serde {
    use std::fmt;
    use std::marker::PhantomData;
    use std::str::FromStr;

    use serde::de::{Error, Visitor};

    use super::{ConversionError, Date, Numeric, Time, Timestamp, Uuid};

    struct CanonicalText<T>(PhantomData<T>);

    impl<T: FromStr<Err = ConversionError>> Visitor<'_> for CanonicalText<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("the text of a Parallax value")
        }

        fn visit_str<E: Error>(self, text: &str) -> Result<T, E> {
            text.parse().map_err(E::custom)
        }
    }

    macro_rules! serialize_as_text {
        ($($value_type:ty),+) => {$(
            impl serde::Serialize for $value_type {
                fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                    serializer.collect_str(self)
                }
            }

            impl<'de> serde::Deserialize<'de> for $value_type {
                fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                    deserializer.deserialize_str(CanonicalText(PhantomData))
                }
            }
        )+};
    }

    serialize_as_text!(Date, Numeric, Time, Timestamp, Uuid);
}
