//! [`Exact`]: a value decoded into `T` where `T` holds it, and refused where it does not, never
//! changed and never a panic.
//!
//! A Postgres `date`, `timestamp` and `timestamptz` may hold infinity and -infinity and years from
//! 4713 BC to past 200,000 AD, and a `time` holds `24:00:00`; the type descriptor says so of every
//! such column (`infinity`, the bounds). chrono's and time's types hold none of these, and sqlx's
//! decoders meet them by adding to an epoch: chrono's addition panics past its range and wraps a
//! time of day at midnight, so `24:00:00` arrives as `00:00:00`. The macros decode such a column
//! through `Exact`, which reads the value itself and refuses what the Rust type cannot hold, so a
//! read is exact or an error naming the column. A SQLite column declared a date or a time is read
//! through it too, since SQLite stores any value there, and so is a MySQL or SQLite BOOLEAN, which can hold 5.

/// A value of `T`, decoded exactly: what `T` cannot hold is an error when the row is read.
#[cfg(feature = "_sqlx")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Exact<T>(pub T);

// The readers the date and time decoders share, which only `chrono` and `time` call.
#[cfg(feature = "postgres")]
#[cfg_attr(not(any(feature = "chrono", feature = "_time")), allow(dead_code, unused_macros, unused_imports))]
mod postgres {
    use crate::BoxError as BoxDynError;

    /// Days from 2000-01-01, as Postgres sends a `date`; `i32::MAX` and `i32::MIN` are its
    /// infinities.
    pub(crate) fn days_bytes(bytes: &[u8]) -> Result<i32, BoxDynError> {
        let days = i32::from_be_bytes(bytes.try_into()?);
        finite(days == i32::MAX, days == i32::MIN)?;
        Ok(days)
    }

    /// Microseconds from 2000-01-01 00:00:00, as Postgres sends a `timestamp` (and a `timestamptz`,
    /// in UTC); `i64::MAX` and `i64::MIN` are its infinities.
    pub(crate) fn micros_bytes(bytes: &[u8]) -> Result<i64, BoxDynError> {
        let micros = i64::from_be_bytes(bytes.try_into()?);
        finite(micros == i64::MAX, micros == i64::MIN)?;
        Ok(micros)
    }

    /// Microseconds from midnight, as Postgres sends a `time`, up to 24:00:00 itself.
    pub(crate) fn time_of_day_bytes(bytes: &[u8]) -> Result<i64, BoxDynError> {
        let micros = i64::from_be_bytes(bytes.try_into()?);
        if !(0..86_400_000_000).contains(&micros) {
            return Err("24:00:00 is no Rust time of day: read the column as text (`x::text`) to keep it".into());
        }
        Ok(micros)
    }

    /// Microseconds from midnight and offset in seconds west of UTC, as Postgres sends a `timetz`.
    pub(crate) fn timetz_bytes(bytes: &[u8]) -> Result<(i64, i32), BoxDynError> {
        if bytes.len() != 12 {
            return Err(format!("expected 12 bytes for timetz, got {}", bytes.len()).into());
        }
        let micros = time_of_day_bytes(&bytes[..8])?;
        let offset = i32::from_be_bytes(bytes[8..12].try_into()?);
        Ok((micros, offset))
    }

    fn finite(infinity: bool, minus_infinity: bool) -> Result<(), BoxDynError> {
        match (infinity, minus_infinity) {
            (true, _) => Err("infinity is no Rust date or time: read the column as text (`x::text`) to keep it".into()),
            (_, true) => Err("-infinity is no Rust date or time: read the column as text (`x::text`) to keep it".into()),
            _ => Ok(()),
        }
    }

    #[derive(Debug)]
    pub(crate) struct OutOfRange(pub(crate) &'static str);

    impl std::fmt::Display for OutOfRange {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "the value is out of {}'s range: read the column as text (`x::text`) to keep it", self.0)
        }
    }

    impl std::error::Error for OutOfRange {}

    pub(crate) fn out_of_range(ty: &'static str) -> BoxDynError {
        OutOfRange(ty).into()
    }

    /// What only sqlx reads: a value as it hands one over, in its binary or its text form.
    #[cfg(feature = "_sqlx")]
    mod of_sqlx {
        use super::super::Exact;
        use super::*;
        use crate::pg_binary::PgBinary;
        #[cfg(any(feature = "chrono", feature = "_time"))]
        use crate::sqlx::postgres::types::PgTimeTz;
        use crate::sqlx::postgres::{PgHasArrayType, PgTypeInfo, PgValueFormat, PgValueRef, Postgres};
        use crate::sqlx::{Decode, Type};

        impl<T: Type<Postgres>> Type<Postgres> for Exact<T> {
            fn type_info() -> PgTypeInfo {
                T::type_info()
            }

            fn compatible(ty: &PgTypeInfo) -> bool {
                T::compatible(ty)
            }
        }

        impl<T: PgHasArrayType> PgHasArrayType for Exact<T> {
            fn array_type_info() -> PgTypeInfo {
                T::array_type_info()
            }

            fn array_compatible(ty: &PgTypeInfo) -> bool {
                T::array_compatible(ty)
            }
        }

        /// A value in text, which Postgres writes `infinity` and `24:00:00` in too.
        fn text<'r>(value: &PgValueRef<'r>) -> Result<&'r str, BoxDynError> {
            let text = value.as_str()?;
            finite(text == "infinity", text == "-infinity")?;
            if text.starts_with("24:00:00") {
                return Err("24:00:00 is no Rust time of day: read the column as text (`x::text`) to keep it".into());
            }
            Ok(text)
        }

        /// Each reads a binary value here and hands a text one, once checked, to sqlx's decoder.
        macro_rules! exact {
            ($($ty:ty),*) => {
                $(impl<'r> Decode<'r, Postgres> for Exact<$ty> {
                    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
                        Ok(Exact(match value.format() {
                            PgValueFormat::Binary => PgBinary::decode_pg_binary(value.as_bytes()?, 0)?,
                            PgValueFormat::Text => {
                                text(&value)?;
                                <$ty as Decode<'r, Postgres>>::decode(value)?
                            }
                        }))
                    }
                })*
            };
        }
        #[cfg(feature = "chrono")]
        exact!(::chrono::NaiveDate, ::chrono::NaiveTime, ::chrono::NaiveDateTime, ::chrono::DateTime<::chrono::Utc>, PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset>);
        #[cfg(feature = "_time")]
        exact!(::time::Date, ::time::Time, ::time::PrimitiveDateTime, ::time::OffsetDateTime, PgTimeTz<::time::Time, ::time::UtcOffset>);
    }
}

#[cfg(all(feature = "postgres", feature = "jiff"))]
pub(crate) use postgres::OutOfRange;

#[cfg(all(feature = "postgres", feature = "chrono"))]
pub(crate) mod chrono {
    use super::postgres::{days_bytes, micros_bytes, out_of_range, time_of_day_bytes, timetz_bytes};
    use crate::BoxError as BoxDynError;
    use ::chrono::{FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};

    /// 2000-01-01, which Postgres counts from.
    pub(crate) fn epoch() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2000, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0)).expect("2000-01-01 is a date")
    }

    pub(crate) fn decode_date(bytes: &[u8]) -> Result<NaiveDate, BoxDynError> {
        epoch().date().checked_add_signed(TimeDelta::try_days(days_bytes(bytes)?.into()).ok_or_else(|| out_of_range("chrono"))?).ok_or_else(|| out_of_range("chrono"))
    }

    pub(crate) fn decode_datetime(bytes: &[u8]) -> Result<NaiveDateTime, BoxDynError> {
        epoch().checked_add_signed(TimeDelta::microseconds(micros_bytes(bytes)?)).ok_or_else(|| out_of_range("chrono"))
    }

    pub(crate) fn decode_time(bytes: &[u8]) -> Result<NaiveTime, BoxDynError> {
        let micros = time_of_day_bytes(bytes)?;
        NaiveTime::from_num_seconds_from_midnight_opt((micros / 1_000_000) as u32, (micros % 1_000_000 * 1000) as u32).ok_or_else(|| out_of_range("chrono"))
    }

    pub(crate) fn decode_timetz(bytes: &[u8]) -> Result<(NaiveTime, FixedOffset), BoxDynError> {
        let (micros, offset_secs) = timetz_bytes(bytes)?;
        let time = NaiveTime::from_num_seconds_from_midnight_opt((micros / 1_000_000) as u32, (micros % 1_000_000 * 1000) as u32).ok_or_else(|| out_of_range("chrono"))?;
        let offset = FixedOffset::west_opt(offset_secs).ok_or_else(|| out_of_range("chrono"))?;
        Ok((time, offset))
    }
}

#[cfg(all(feature = "postgres", feature = "_time"))]
pub(crate) mod time {
    use super::postgres::{days_bytes, micros_bytes, out_of_range, time_of_day_bytes, timetz_bytes};
    use crate::BoxError as BoxDynError;
    use ::time::{Date, Duration, Month, PrimitiveDateTime, Time, UtcOffset};

    /// 2000-01-01, which Postgres counts from.
    pub(crate) fn epoch() -> PrimitiveDateTime {
        Date::from_calendar_date(2000, Month::January, 1).expect("2000-01-01 is a date").midnight()
    }

    pub(crate) fn decode_date(bytes: &[u8]) -> Result<Date, BoxDynError> {
        epoch().date().checked_add(Duration::days(days_bytes(bytes)?.into())).ok_or_else(|| out_of_range("time"))
    }

    pub(crate) fn decode_datetime(bytes: &[u8]) -> Result<PrimitiveDateTime, BoxDynError> {
        epoch().checked_add(Duration::microseconds(micros_bytes(bytes)?)).ok_or_else(|| out_of_range("time"))
    }

    pub(crate) fn decode_time(bytes: &[u8]) -> Result<Time, BoxDynError> {
        let micros = time_of_day_bytes(bytes)?;
        let (h, m, s, us) = (micros / 3_600_000_000, micros / 60_000_000 % 60, micros / 1_000_000 % 60, micros % 1_000_000);
        Ok(Time::from_hms_micro(h as u8, m as u8, s as u8, us as u32)?)
    }

    pub(crate) fn decode_timetz(bytes: &[u8]) -> Result<(Time, UtcOffset), BoxDynError> {
        let (micros, offset_secs) = timetz_bytes(bytes)?;
        let (h, m, s, us) = (micros / 3_600_000_000, micros / 60_000_000 % 60, micros / 1_000_000 % 60, micros % 1_000_000);
        let time = Time::from_hms_micro(h as u8, m as u8, s as u8, us as u32)?;
        // Postgres stores seconds west of UTC; time::UtcOffset uses seconds east of UTC.
        let offset = UtcOffset::from_whole_seconds(offset_secs.checked_neg().ok_or_else(|| out_of_range("time"))?).map_err(|_| out_of_range("time"))?;
        Ok((time, offset))
    }
}

/// A Postgres `numeric` as a `rust_decimal::Decimal`, read from the value itself: one past the
/// Decimal's 96 bits or 28 decimal places, NaN and the infinities are errors. sqlx 0.8's own decoder
/// panics on the first.
#[cfg(all(feature = "postgres", feature = "rust_decimal"))]
pub(crate) mod decimal {
    use super::postgres::out_of_range;
    use crate::BoxError as BoxDynError;
    use ::rust_decimal::Decimal;

    #[cfg(feature = "_sqlx")]
    impl<'r> crate::sqlx::Decode<'r, crate::sqlx::Postgres> for super::Exact<Decimal> {
        fn decode(value: crate::sqlx::postgres::PgValueRef<'r>) -> Result<Self, BoxDynError> {
            use crate::sqlx::postgres::PgValueFormat;
            Ok(super::Exact(match value.format() {
                PgValueFormat::Binary => binary(value.as_bytes()?)?,
                PgValueFormat::Text => {
                    let text = value.as_str()?;
                    special(text)?;
                    Decimal::from_str_exact(text).map_err(|_| out_of_range("rust_decimal"))?
                }
            }))
        }
    }

    fn special(text: &str) -> Result<(), BoxDynError> {
        match text {
            "NaN" => Err("NaN is no Rust decimal: read the column as text (`x::text`) to keep it".into()),
            "Infinity" | "-Infinity" => Err(format!("{text} is no Rust decimal: read the column as text (`x::text`) to keep it").into()),
            _ => Ok(()),
        }
    }

    /// The binary `numeric`: the count of its base-10000 digits, the weight of the first, its sign
    /// and its scale, each 16 bits, then the digits.
    pub(crate) fn binary(bytes: &[u8]) -> Result<Decimal, BoxDynError> {
        let field = |at: usize| -> Result<u16, BoxDynError> { Ok(u16::from_be_bytes(bytes.get(at..at + 2).ok_or("a numeric shorter than its header")?.try_into()?)) };
        let (count, weight, sign, kept) = (usize::from(field(0)?), field(2)? as i16, field(4)?, u32::from(field(6)?));
        match sign {
            0x0000 | 0x4000 => {}
            0xC000 => special("NaN")?,
            0xD000 => special("Infinity")?,
            _ => special("-Infinity")?,
        }
        let mut mantissa: i128 = 0;
        for i in 0..count {
            let digit = i128::from(field(8 + 2 * i)?);
            mantissa = mantissa.checked_mul(10_000).and_then(|m| m.checked_add(digit)).ok_or_else(|| out_of_range("rust_decimal"))?;
        }
        // The digits are the mantissa times 10000 to the power of the last digit's weight.
        let exponent = 4 * (i32::from(weight) - count as i32 + 1);
        let mut scale = 0u32;
        if exponent >= 0 {
            let power = 10i128.checked_pow(exponent as u32).ok_or_else(|| out_of_range("rust_decimal"))?;
            mantissa = mantissa.checked_mul(power).ok_or_else(|| out_of_range("rust_decimal"))?;
        } else {
            scale = exponent.unsigned_abs();
        }
        // The scale Postgres keeps: the zeros a digit pads past it dropped, and those it shows kept.
        while scale > kept && mantissa % 10 == 0 {
            mantissa /= 10;
            scale -= 1;
        }
        while scale < kept {
            mantissa = mantissa.checked_mul(10).ok_or_else(|| out_of_range("rust_decimal"))?;
            scale += 1;
        }
        if sign == 0x4000 {
            mantissa = -mantissa;
        }
        Decimal::try_from_i128_with_scale(mantissa, scale).map_err(|_| out_of_range("rust_decimal"))
    }

    #[cfg(test)]
    mod tests {
        use super::{binary, Decimal};
        use std::str::FromStr;

        /// The binary `numeric` of a count, weight, sign, scale and digits.
        fn numeric(weight: i16, sign: u16, scale: u16, digits: &[u16]) -> Vec<u8> {
            let mut out = Vec::new();
            for field in [digits.len() as u16, weight as u16, sign, scale].into_iter().chain(digits.iter().copied()) {
                out.extend_from_slice(&field.to_be_bytes());
            }
            out
        }

        #[test]
        fn a_numeric_reads_exactly_or_is_refused() {
            // 1.50: one digit before the point, 5000 after it, with a scale of 2.
            assert_eq!(binary(&numeric(0, 0, 2, &[1, 5000])).unwrap(), Decimal::from_str("1.50").unwrap());
            assert_eq!(binary(&numeric(0, 0x4000, 2, &[1, 5000])).unwrap(), Decimal::from_str("-1.50").unwrap());
            // 120000: 12 in the 10000s place.
            assert_eq!(binary(&numeric(1, 0, 0, &[12])).unwrap(), Decimal::from(120_000));
            // 0.0001
            assert_eq!(binary(&numeric(-1, 0, 4, &[1])).unwrap(), Decimal::from_str("0.0001").unwrap());
            assert_eq!(binary(&numeric(0, 0, 0, &[])).unwrap(), Decimal::ZERO);
            // 10^40 is past 96 bits, and NaN is no decimal.
            assert!(binary(&numeric(10, 0, 0, &[1])).is_err());
            assert!(binary(&numeric(0, 0xC000, 0, &[])).is_err());
        }
    }
}

/// A Postgres `numeric` as a `bigdecimal::BigDecimal`, which holds every finite one, with the zeros it shows:
/// sqlx's own decoder reads `1.50` as `1.5000`.
#[cfg(all(feature = "postgres", feature = "bigdecimal", feature = "_sqlx"))]
impl<'r> crate::sqlx::Decode<'r, crate::sqlx::Postgres> for Exact<crate::sqlx::types::BigDecimal> {
    fn decode(value: crate::sqlx::postgres::PgValueRef<'r>) -> Result<Self, crate::sqlx::error::BoxDynError> {
        use crate::sqlx::postgres::PgValueFormat;
        Ok(Exact(match value.format() {
            PgValueFormat::Binary => crate::pg_binary::PgBinary::decode_pg_binary(value.as_bytes()?, 0)?,
            PgValueFormat::Text => value.as_str()?.parse().map_err(|e| format!("{e}: read the column as text (`x::text`) to keep it"))?,
        }))
    }
}

/// A MySQL text column as a `String`, whatever its collation: sqlx 0.8 refuses text with a binary
/// collation (`utf8mb4_bin`) for a `String`, which the engine has typed as text, and 0.9 reads it.
#[cfg(feature = "mysql")]
pub(crate) mod mysql {
    use super::Exact;
    use crate::sqlx::error::BoxDynError;
    use crate::sqlx::mysql::{MySql, MySqlTypeInfo, MySqlValueRef};
    use crate::sqlx::{Decode, Type, ValueRef};

    impl Type<MySql> for Exact<String> {
        fn type_info() -> MySqlTypeInfo {
            <String as Type<MySql>>::type_info()
        }

        fn compatible(ty: &MySqlTypeInfo) -> bool {
            <String as Type<MySql>>::compatible(ty) || <Vec<u8> as Type<MySql>>::compatible(ty)
        }
    }

    /// A DECIMAL as a `rust_decimal::Decimal`, or an error where it has more digits than one holds: MySQL's has
    /// up to 65, 30 of them after the point. sqlx's own decoder rounds those past the 28th.
    #[cfg(feature = "rust_decimal")]
    impl<'r> Decode<'r, MySql> for Exact<rust_decimal::Decimal> {
        fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
            decimal(<&str as Decode<'r, MySql>>::decode(value)?).map(Exact)
        }
    }

    /// The value of a DECIMAL's text, which has a zero for each place the column does and the value doesn't, and a
    /// ZEROFILL one's before it too.
    #[cfg(feature = "rust_decimal")]
    pub(crate) fn decimal(text: &str) -> Result<rust_decimal::Decimal, BoxDynError> {
        let digits = |text: &str| {
            let text = text.trim_start_matches('-').trim_start_matches('0');
            if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text.to_owned() }
        };
        let read = text.parse::<rust_decimal::Decimal>().ok().filter(|read| digits(&read.to_string()) == digits(text));
        read.ok_or_else(|| "the value is out of rust_decimal's range: read the column as text (`cast(x as char)`) to keep it".into())
    }

    /// A `bigdecimal::BigDecimal` holds every DECIMAL.
    #[cfg(feature = "bigdecimal")]
    impl<'r> Decode<'r, MySql> for Exact<bigdecimal::BigDecimal> {
        fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
            <bigdecimal::BigDecimal as Decode<'r, MySql>>::decode(value).map(Exact)
        }
    }

    macro_rules! decimal {
        ($feature:literal, $ty:ty) => {
            #[cfg(feature = $feature)]
            impl Type<MySql> for Exact<$ty> {
                fn type_info() -> MySqlTypeInfo {
                    <$ty as Type<MySql>>::type_info()
                }

                fn compatible(ty: &MySqlTypeInfo) -> bool {
                    <$ty as Type<MySql>>::compatible(ty)
                }
            }
        };
    }
    decimal!("rust_decimal", rust_decimal::Decimal);
    decimal!("bigdecimal", bigdecimal::BigDecimal);

    /// A TINYINT(1), MySQL's BOOLEAN, which can hold any number of a byte: sqlx reads each but 0 as `true`.
    impl Type<MySql> for Exact<bool> {
        fn type_info() -> MySqlTypeInfo {
            <bool as Type<MySql>>::type_info()
        }

        fn compatible(ty: &MySqlTypeInfo) -> bool {
            <bool as Type<MySql>>::compatible(ty)
        }
    }

    impl<'r> Decode<'r, MySql> for Exact<bool> {
        fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
            match <i64 as Decode<'r, MySql>>::decode(value)? {
                0 => Ok(Exact(false)),
                1 => Ok(Exact(true)),
                other => Err(format!("the column holds {other}, which is neither 0 nor 1: read it as a number (`x + 0`) to keep it").into()),
            }
        }
    }

    /// An integer MySQL sends as a signed or an unsigned one, by how it ran the statement. sqlx reads neither as
    /// the other.
    macro_rules! integers {
        ($($ty:ty),+) => {
            $(
                impl Type<MySql> for Exact<$ty> {
                    fn type_info() -> MySqlTypeInfo {
                        <$ty as Type<MySql>>::type_info()
                    }

                    fn compatible(ty: &MySqlTypeInfo) -> bool {
                        <i64 as Type<MySql>>::compatible(ty) || <u64 as Type<MySql>>::compatible(ty)
                    }
                }

                impl<'r> Decode<'r, MySql> for Exact<$ty> {
                    fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
                        let unsigned = <u64 as Type<MySql>>::compatible(&value.type_info());
                        let read = if unsigned { <u64 as Decode<'r, MySql>>::decode(value)?.try_into()? } else { <i64 as Decode<'r, MySql>>::decode(value)?.try_into()? };
                        Ok(Exact(read))
                    }
                }
            )+
        };
    }
    integers!(i8, i16, i32, i64, u8, u16, u32, u64);

    impl<'r> Decode<'r, MySql> for Exact<String> {
        fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
            let bytes = <&[u8] as Decode<'r, MySql>>::decode(value)?;
            Ok(Exact(std::str::from_utf8(bytes)?.to_owned()))
        }
    }
}

#[cfg(all(test, feature = "mysql", feature = "rust_decimal"))]
mod mysql_tests {
    #[test]
    fn a_decimal_reads_exactly_or_is_refused() {
        let read = |text: &str| super::mysql::decimal(text).map(|d| d.normalize().to_string()).map_err(drop);
        // `decimal(65,30)`: each value has 30 places, and a Decimal holds 28.
        assert_eq!(read("12345.670000000000000000000000000000"), Ok("12345.67".into()));
        assert_eq!(read("-0.000000000000000000000000000100"), Ok("-0.0000000000000000000000000001".into()));
        assert_eq!(read("0.000000000000000000000000000000"), Ok("0".into()));
        assert_eq!(read("0.000000000000000000000000000010"), Err(()));
        assert_eq!(read("12345678901234567890.123456789000000000000000000000"), Ok("12345678901234567890.123456789".into()));
        assert_eq!(read("12345678901234567890123456789012345.123456789012345678901234567890"), Err(()));
        assert_eq!((read("00000012.50"), read("00000000.00"), read("-0.10")), (Ok("12.5".into()), Ok("0".into()), Ok("-0.1".into())));
        assert_eq!((read("120"), read("79228162514264337593543950335.00")), (Ok("120".into()), Ok("79228162514264337593543950335".into())));
    }
}

/// A SQLite column declared a date, a time or a BOOLEAN. SQLite stores a value of any kind there, so what is read
/// of a date is text in a form SQLite's own date functions read: `2026-10-20`, a space or a `T`, `12:00`, `:00`,
/// a fraction, and `Z` or an offset. Anything else is an error, where sqlx's decoders read a number as
/// seconds, and each crate's parser takes forms the others refuse (chrono, `24-10-20` as the year 24).
#[cfg(feature = "sqlite")]
#[cfg_attr(not(any(feature = "chrono", feature = "_time")), allow(dead_code, unused_macros))]
mod sqlite {
    use super::Exact;
    #[cfg(any(feature = "chrono", feature = "_time"))]
    use crate::document::Text;
    #[cfg(any(feature = "chrono", feature = "_time"))]
    use crate::moment::Moment;
    use crate::moment::{number, Parts};
    use crate::sqlx::error::BoxDynError;
    use crate::sqlx::sqlite::{Sqlite, SqliteTypeInfo, SqliteValueRef};
    use crate::sqlx::{Decode, Type, TypeInfo, ValueRef};

    fn is_number(ty: &SqliteTypeInfo) -> bool {
        matches!(ty.name(), "INTEGER" | "REAL")
    }

    impl<T: Type<Sqlite>> Type<Sqlite> for Exact<T> {
        fn type_info() -> SqliteTypeInfo {
            T::type_info()
        }

        /// A number too, for the decoder's error to say how to read it.
        fn compatible(ty: &SqliteTypeInfo) -> bool {
            is_number(ty) || T::compatible(ty)
        }
    }

    /// The value `parse` reads from the text, or the error that says how to read what is no `what`.
    fn read<T>(value: SqliteValueRef<'_>, what: &str, parse: impl Fn(&str) -> Option<T>) -> Result<T, BoxDynError> {
        // A cast to a number would read the text of another row as the number it begins with.
        if is_number(&value.type_info()) {
            return Err("the column holds a number here, which may count seconds, milliseconds or days: where every row holds one, read it as `cast(x as integer)`, or `cast(x as real)` where it has a fraction, and else as `cast(x as text)`".into());
        }
        let text = <&str as Decode<Sqlite>>::decode(value)?;
        parse(text).ok_or_else(|| format!("the column holds {text:?}, which is no {what}: read it as text (`cast(x as text)`) to keep it").into())
    }

    /// A column declared BOOLEAN: 0 or 1. sqlx reads any other number as the integer SQLite makes of it, and refuses text and bytes itself.
    impl<'r> Decode<'r, Sqlite> for Exact<bool> {
        fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
            let neither = |number: &dyn std::fmt::Display, kind| format!("the column holds {number}, which is neither 0 nor 1: read it as a number (`cast(x as {kind})`) to keep it").into();
            // Each as it is stored: an integer past 2^53 is no f64, and a real past 2^63 no integer.
            if value.type_info().name() == "REAL" {
                let number = <f64 as Decode<Sqlite>>::decode(value)?;
                return if number == 0.0 || number == 1.0 { Ok(Exact(number == 1.0)) } else { Err(neither(&number, "real")) };
            }
            match <i64 as Decode<Sqlite>>::decode(value)? {
                0 => Ok(Exact(false)),
                1 => Ok(Exact(true)),
                number => Err(neither(&number, "integer")),
            }
        }
    }

    /// A SQLite column declared `UUID`: its 16 bytes, as sqlx writes a `Uuid`, or its text.
    #[cfg(feature = "uuid")]
    impl<'r> Decode<'r, Sqlite> for Exact<::uuid::Uuid> {
        fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
            match value.type_info().name() {
                "BLOB" => {
                    let bytes = <&[u8] as Decode<Sqlite>>::decode(value)?;
                    ::uuid::Uuid::from_slice(bytes).map(Exact).map_err(|_| format!("the column holds {} bytes, and a UUID is 16: read it as `cast(x as blob)` to keep them", bytes.len()).into())
                }
                "TEXT" => read(value, "UUID", |text| ::uuid::Uuid::try_parse(text).ok()).map(Exact),
                _ => Err("the column holds a number here, which is no UUID: read it as `cast(x as text)` to keep it".into()),
            }
        }
    }

    /// The year, month and day of `2026-10-20`.
    fn date(text: &str) -> Option<Parts> {
        let mut parts = text.splitn(3, '-');
        let (year, month, day) = (number(parts.next()?, 4)?, number(parts.next()?, 2)?, number(parts.next()?, 2)?);
        Some(Parts { date: Some((year as i32, month as u8, day as u8)), ..Parts::default() })
    }

    /// The hour, minute, second and nanosecond of `12:00`, `12:00:00` or `12:00:00.123`.
    fn clock(text: &str) -> Option<Parts> {
        let (whole, nanos) = match text.split_once('.') {
            Some((whole, fraction)) if whole.len() == 8 && fraction.len() <= 9 => (whole, number(fraction, fraction.len())? * 10_u32.pow(9 - fraction.len() as u32)),
            Some(_) => return None,
            None => (text, 0),
        };
        let mut parts = whole.splitn(3, ':');
        let (hour, minute, second) = (number(parts.next()?, 2)?, number(parts.next()?, 2)?, parts.next().map_or(Some(0), |s| number(s, 2))?);
        Some(Parts { clock: Some((hour as u8, minute as u8, second as u8, nanos)), ..Parts::default() })
    }

    /// The date and the time of a text that holds both, and the seconds its zone is east of UTC: none
    /// where it names no zone, as SQLite reads it.
    fn instant(text: &str) -> Option<Parts> {
        let (day, rest) = text.split_once([' ', 'T'])?;
        let (time, east) = match (rest.strip_suffix('Z'), rest.find(['+', '-'])) {
            (Some(time), _) => (time, 0),
            (None, None) => (rest, 0),
            (None, Some(at)) => {
                let (hours, minutes) = rest[at + 1..].split_once(':')?;
                let (hours, minutes) = (number(hours, 2).filter(|h| *h < 15)?, number(minutes, 2).filter(|m| *m < 60)?);
                let east = (hours * 3600 + minutes * 60) as i32;
                (&rest[..at], if rest[at..].starts_with('-') { -east } else { east })
            }
        };
        Some(Parts { date: date(day)?.date, east: Some(east), ..clock(time)? })
    }

    /// One with no zone holds the UTC a text with none is in, and no other.
    fn local(text: &str) -> Option<Parts> {
        instant(text).filter(|parts| parts.east == Some(0)).map(|parts| Parts { east: None, ..parts })
    }

    /// Each crate's types, as a column of the table and as a value of it inside a JSON document.
    macro_rules! exact {
        ($($ty:ty, $what:literal, $parts:ident;)*) => {$(
            impl<'r> Decode<'r, Sqlite> for Exact<$ty> {
                fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
                    read(value, $what, |text| $parts(text).and_then(Moment::of)).map(Exact)
                }
            }

            impl Text<crate::document::Sqlite> for $ty {
                type Value = Self;

                fn read(text: &str) -> Option<Self> {
                    $parts(text).and_then(Moment::of)
                }
            }
        )*};
    }

    #[cfg(feature = "chrono")]
    exact! {
        ::chrono::NaiveDate, "date, as `2026-10-20`", date;
        ::chrono::NaiveTime, "time of day, as `12:00:00`", clock;
        ::chrono::NaiveDateTime, "date and time in UTC, as `2026-10-20 12:00:00`", local;
        ::chrono::DateTime<::chrono::Utc>, "date and time, as `2026-10-20T12:00:00Z`", instant;
    }

    #[cfg(feature = "_time")]
    exact! {
        ::time::Date, "date, as `2026-10-20`", date;
        ::time::Time, "time of day, as `12:00:00`", clock;
        ::time::PrimitiveDateTime, "date and time in UTC, as `2026-10-20 12:00:00`", local;
        ::time::OffsetDateTime, "date and time, as `2026-10-20T12:00:00Z`", instant;
    }
}

/// The digits of a decimal with no exponent, or none for one of more than `most` of them, which may be too many to
/// write out.
#[cfg(all(feature = "bigdecimal", any(feature = "tiberius_0_13", feature = "clickhouse_0_15")))]
pub(crate) fn plain(value: &::bigdecimal::BigDecimal, most: usize) -> Option<String> {
    let (digits, scale) = value.as_bigint_and_exponent();
    plain_digits(digits.sign() == ::bigdecimal::num_bigint::Sign::Minus, &digits.magnitude().to_string(), scale, most)
}

/// [`plain`], of the digits `written`, the last `scale` of them after the point.
#[cfg(any(feature = "mysql", feature = "tiberius_0_13", feature = "clickhouse_0_15"))]
pub(crate) fn plain_digits(negative: bool, written: &str, scale: i64, most: usize) -> Option<String> {
    let written = written.trim_start_matches('0');
    let kept = written.trim_end_matches('0');
    // How many digits stand after the point, fewer than none where zeros follow them.
    let after = if kept.is_empty() { 0 } else { i128::from(scale) - (written.len() - kept.len()) as i128 };
    let before = kept.len() as i128 - after;
    if before.max(0) + after.max(0) > most as i128 {
        return None;
    }
    let sign = if negative && !kept.is_empty() { "-" } else { "" };
    let padded = format!("{}{kept}{}", "0".repeat((1 - before).max(0) as usize), "0".repeat((-after).max(0) as usize));
    let (whole, part) = padded.split_at(padded.len() - after.max(0) as usize);
    Some(format!("{sign}{whole}{}{part}", if part.is_empty() { "" } else { "." }))
}
