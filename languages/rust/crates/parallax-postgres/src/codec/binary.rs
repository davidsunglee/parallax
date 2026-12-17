//! Postgres's binary formats of the scalar types whose values the driver
//! does not carry as Parallax holds them.

use std::error::Error;

use bytes::{Buf, BufMut, BytesMut};
use parallax_core::{Date, NativeCell, Numeric, TemporalBound, Time, Timestamp, Uuid};
use tokio_postgres::types::{FromSql, IsNull, Kind, Type};

type Failure = Box<dyn Error + Sync + Send>;

/// Microseconds from the Unix epoch to Postgres's, 2000-01-01T00:00:00Z.
const EPOCH_MICROSECONDS: i64 = 946_684_800_000_000;
/// Days from the Unix epoch to Postgres's.
const EPOCH_DAYS: i32 = 10_957;

const NUMERIC_NEGATIVE: u16 = 0x4000;
const NUMERIC_POSITIVE: u16 = 0x0000;
/// Decimal digits in one of a Postgres numeric's base-10000 digits.
const GROUP: usize = 4;

/// Refuses to bind a value to a parameter of another server type.
fn expect(ty: &Type, expected: &Type) -> Result<(), Failure> {
    if ty == expected {
        Ok(())
    } else {
        Err(format!("a {expected} value cannot bind a parameter of type {ty}").into())
    }
}

/// A one-dimensional array of `element` values, each written by `put`, or
/// an empty array of no dimension, refusing a parameter that is not an
/// array of `element`.
pub(super) fn put_array<V>(
    element: &Type,
    values: &[V],
    ty: &Type,
    out: &mut BytesMut,
    put: impl Fn(&V, &Type, &mut BytesMut) -> Result<IsNull, Failure>,
) -> Result<IsNull, Failure> {
    if !matches!(ty.kind(), Kind::Array(field) if field == element) {
        return Err(format!("an array of {element} cannot bind a parameter of type {ty}").into());
    }
    let length = i32::try_from(values.len())?;
    out.put_i32(i32::from(length > 0));
    let flags = out.len();
    out.put_i32(0);
    out.put_u32(element.oid());
    if length > 0 {
        out.put_i32(length);
        out.put_i32(1);
    }
    let mut has_nulls = false;
    for value in values {
        let start = out.len();
        out.put_i32(0);
        let written = match put(value, element, out)? {
            IsNull::Yes => -1,
            IsNull::No => i32::try_from(out.len() - start - 4)?,
        };
        out[start..start + 4].copy_from_slice(&written.to_be_bytes());
        has_nulls |= written < 0;
    }
    out[flags..flags + 4].copy_from_slice(&i32::from(has_nulls).to_be_bytes());
    Ok(IsNull::No)
}

pub(super) fn put_timestamp(
    timestamp: Timestamp,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Failure> {
    expect(ty, &Type::TIMESTAMPTZ)?;
    out.put_i64(timestamp.unix_microseconds() - EPOCH_MICROSECONDS);
    Ok(IsNull::No)
}

/// An axis endpoint, the open end as Postgres's `infinity`.
pub(super) fn put_temporal_bound(
    bound: TemporalBound,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Failure> {
    match bound {
        TemporalBound::At(instant) => put_timestamp(instant, ty, out),
        TemporalBound::Infinity => {
            expect(ty, &Type::TIMESTAMPTZ)?;
            out.put_i64(i64::MAX);
            Ok(IsNull::No)
        }
    }
}

pub(super) fn put_date(date: Date, ty: &Type, out: &mut BytesMut) -> Result<IsNull, Failure> {
    expect(ty, &Type::DATE)?;
    out.put_i32(date.unix_days() - EPOCH_DAYS);
    Ok(IsNull::No)
}

pub(super) fn put_time(time: Time, ty: &Type, out: &mut BytesMut) -> Result<IsNull, Failure> {
    expect(ty, &Type::TIME)?;
    out.put_u64(time.microseconds_since_midnight());
    Ok(IsNull::No)
}

pub(super) fn put_uuid(uuid: Uuid, ty: &Type, out: &mut BytesMut) -> Result<IsNull, Failure> {
    expect(ty, &Type::UUID)?;
    out.put_slice(uuid.as_bytes());
    Ok(IsNull::No)
}

/// A numeric as Postgres's base-10000 digits: the coefficient's decimal
/// digits split into groups of four either side of the point, with leading
/// and trailing zero groups left out and the weight of the first kept.
pub(super) fn put_numeric(
    numeric: &Numeric,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Failure> {
    expect(ty, &Type::NUMERIC)?;
    let scale = numeric.scale();
    let display_scale = u16::try_from(scale).map_err(|_| {
        format!("a numeric of scale {scale} has more fraction digits than Postgres holds")
    })?;
    let digits = numeric.digits();
    let fraction = usize::try_from(scale)?;
    let (integer, fractional) = digits.split_at(digits.len().saturating_sub(fraction));
    let integer_pad = (GROUP - integer.len() % GROUP) % GROUP;
    let fraction_lead = fraction - fractional.len();
    let fraction_pad = (GROUP - fraction % GROUP) % GROUP;
    let padded: Vec<u8> = std::iter::repeat_n(0, integer_pad)
        .chain(integer.iter().copied())
        .chain(std::iter::repeat_n(0, fraction_lead))
        .chain(fractional.iter().copied())
        .chain(std::iter::repeat_n(0, fraction_pad))
        .collect();
    let groups: Vec<i16> = padded
        .chunks(GROUP)
        .map(|group| {
            group
                .iter()
                .fold(0_i16, |value, digit| value * 10 + i16::from(*digit))
        })
        .collect();
    let integer_groups = (integer.len() + integer_pad) / GROUP;
    let leading = groups.iter().take_while(|group| **group == 0).count();
    let kept = &groups[leading..];
    let kept = &kept[..kept.len() - kept.iter().rev().take_while(|group| **group == 0).count()];
    let weight = if kept.is_empty() {
        0
    } else {
        i16::try_from(integer_groups)? - 1 - i16::try_from(leading)?
    };
    out.put_i16(i16::try_from(kept.len())?);
    out.put_i16(weight);
    out.put_u16(if numeric.is_negative() {
        NUMERIC_NEGATIVE
    } else {
        NUMERIC_POSITIVE
    });
    out.put_u16(display_scale);
    for group in kept {
        out.put_i16(*group);
    }
    Ok(IsNull::No)
}

/// A cell of any type, as the server encoded it.
pub(super) struct Encoded<'r>(pub(super) &'r [u8]);

impl<'r> FromSql<'r> for Encoded<'r> {
    fn from_sql(_: &Type, raw: &'r [u8]) -> Result<Self, Failure> {
        Ok(Self(raw))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

/// Postgres's version of the binary `jsonb` format: the one byte before the
/// JSON text.
const JSONB_VERSION: u8 = 1;

/// A structured column's JSON text, none for a whole JSON null, which
/// holds no document as SQL NULL does: `jsonb` behind its version byte, or
/// `json` as it is.
pub(super) struct Json<'r>(pub(super) Option<&'r str>);

impl<'r> FromSql<'r> for Json<'r> {
    fn from_sql(ty: &Type, raw: &'r [u8]) -> Result<Self, Failure> {
        let text = if *ty == Type::JSONB {
            match raw.split_first() {
                Some((&JSONB_VERSION, text)) => text,
                _ => return Err("a jsonb cell of an unknown binary version".into()),
            }
        } else {
            raw
        };
        let text = std::str::from_utf8(text)?;
        Ok(Self((text.trim() != "null").then_some(text)))
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::JSONB || *ty == Type::JSON
    }
}

/// A document's JSON text, `jsonb` behind its version byte or `json` as it
/// is, or SQL NULL for none, refusing a parameter of another type.
pub(super) fn put_json(
    text: Option<&str>,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Failure> {
    let Some(text) = text else {
        return Ok(IsNull::Yes);
    };
    if *ty == Type::JSONB {
        out.put_u8(JSONB_VERSION);
    } else {
        expect(ty, &Type::JSON)?;
    }
    out.put_slice(text.as_bytes());
    Ok(IsNull::No)
}

/// `cell` as the server encoded it, refusing a parameter of another type.
pub(super) fn put_native(
    cell: &NativeCell,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Failure> {
    if ty.oid() != cell.type_id() {
        return Err(format!("a cell of type {} cannot bind as {ty}", cell.type_id()).into());
    }
    out.put_slice(cell.bytes());
    Ok(IsNull::No)
}

/// A cell of a type the driver reads into a Parallax value, refusing what
/// no field of the type holds: an infinity, or a value past its range.
pub(super) struct Cell<T>(pub(super) T);

impl FromSql<'_> for Cell<Timestamp> {
    fn from_sql(_: &Type, mut raw: &[u8]) -> Result<Self, Failure> {
        let microseconds = raw.try_get_i64()?;
        if matches!(microseconds, i64::MIN | i64::MAX) {
            return Err("an infinite timestamp is no Timestamp value".into());
        }
        microseconds
            .checked_add(EPOCH_MICROSECONDS)
            .and_then(Timestamp::from_unix_microseconds)
            .map(Self)
            .ok_or_else(|| {
                "a timestamp outside 0001-01-01 to 9999-12-31 is no Timestamp value".into()
            })
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::TIMESTAMPTZ
    }
}

/// An axis end: Postgres's `infinity` the open end, and its `-infinity`
/// an end no milestone holds.
impl FromSql<'_> for Cell<TemporalBound> {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<Self, Failure> {
        let mut peeked = raw;
        match peeked.try_get_i64()? {
            i64::MAX => Ok(Self(TemporalBound::Infinity)),
            i64::MIN => Err("a negative infinite timestamp is no milestone's end".into()),
            _ => Cell::<Timestamp>::from_sql(ty, raw)
                .map(|Cell(instant)| Self(TemporalBound::At(instant))),
        }
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::TIMESTAMPTZ
    }
}

impl FromSql<'_> for Cell<Date> {
    fn from_sql(_: &Type, mut raw: &[u8]) -> Result<Self, Failure> {
        let days = raw.try_get_i32()?;
        if matches!(days, i32::MIN | i32::MAX) {
            return Err("an infinite date is no Date value".into());
        }
        days.checked_add(EPOCH_DAYS)
            .and_then(Date::from_unix_days)
            .map(Self)
            .ok_or_else(|| "a date outside 0001-01-01 to 9999-12-31 is no Date value".into())
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::DATE
    }
}

impl FromSql<'_> for Cell<Time> {
    fn from_sql(_: &Type, mut raw: &[u8]) -> Result<Self, Failure> {
        let microseconds = raw.try_get_u64()?;
        Time::from_microseconds_since_midnight(microseconds)
            .map(Self)
            .ok_or_else(|| "a time of day of 24:00:00 is no Time value".into())
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::TIME
    }
}

impl FromSql<'_> for Cell<Uuid> {
    fn from_sql(_: &Type, raw: &[u8]) -> Result<Self, Failure> {
        <[u8; 16]>::try_from(raw)
            .map(|bytes| Self(Uuid::from_bytes(bytes)))
            .map_err(Into::into)
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::UUID
    }
}

impl FromSql<'_> for Cell<Numeric> {
    fn from_sql(_: &Type, mut raw: &[u8]) -> Result<Self, Failure> {
        let count = usize::try_from(raw.try_get_i16()?)?;
        let weight = i64::from(raw.try_get_i16()?);
        let negative = match raw.try_get_u16()? {
            NUMERIC_POSITIVE => false,
            NUMERIC_NEGATIVE => true,
            _ => return Err("a NaN or infinite numeric is no Numeric value".into()),
        };
        let scale = raw.try_get_u16()?;
        let groups: Vec<i16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .take(count)
            .map(|group| i16::from_be_bytes(*group))
            .collect();
        // The coefficient's decimal digit at each power of ten, from the
        // first group's highest down to the display scale's last.
        let highest = (4 * weight + 3).max(0);
        let digit = |power: i64| {
            let group = weight - power.div_euclid(4);
            usize::try_from(group)
                .ok()
                .and_then(|group| groups.get(group))
                .map_or(0, |value| {
                    let place = u32::try_from(power.rem_euclid(4)).unwrap_or(0);
                    u8::try_from(value / 10_i16.pow(place) % 10).unwrap_or(0)
                })
        };
        let powers = (-i64::from(scale)..=highest).rev();
        let inline = powers.clone().try_fold(0_i128, |coefficient, power| {
            coefficient
                .checked_mul(10)?
                .checked_add(i128::from(digit(power)))
        });
        let numeric = inline.map_or_else(
            || {
                let digits: Vec<u8> = powers.map(digit).collect();
                let numeric = Numeric::from_digits(negative, &digits, scale.into());
                numeric.unwrap_or_else(|| unreachable!("every decimal digit is below ten"))
            },
            |coefficient| {
                let signed = if negative { -coefficient } else { coefficient };
                Numeric::from_i128(signed, scale.into())
            },
        );
        Ok(Self(numeric))
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::NUMERIC
    }
}
