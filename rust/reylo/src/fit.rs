//! [`Fit`]: a value held to the type its statement writes for it, in a structured parameter's column
//! list (`balance numeric(12,2)`) or in a cast Reylo writes as the database's own (MySQL's
//! `:at::datetime(3)`). The database would round one that is finer, or cut the end off a longer text, with no
//! error. So a decimal and a text are refused, and a time is cut to the digits the type keeps, never rounded up
//! to a later one.

use crate::json::entries;
use serde_json::value::RawValue;
use std::borrow::Cow;

/// What the type written for a value holds.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    /// A decimal of `precision` digits, `scale` of them after the point.
    Digits { precision: u32, scale: i32 },
    /// A time that keeps this many digits after its seconds.
    Fraction(u32),
    /// A text of this many characters at most, or bytes.
    Length { most: u64, bytes: bool },
    /// Bytes, this many exactly (MySQL's `binary(16)`, which adds zero bytes to fewer) or at most.
    Bytes { most: u64, exact: bool },
    /// Postgres's `"char"`, one byte.
    Char,
    /// Postgres's `money`, in cents.
    Money,
    /// MySQL's `YEAR`, which holds 0 and 1901 to 2155: it reads 26 as 2026 and any other year as NULL.
    Year,
    /// A composite, by those of its fields that have a limit.
    Fields(&'static [(&'static str, Limit)]),
}

/// A value of a type whose limits a statement can write.
#[doc(hidden)]
pub trait Fit: Sized {
    /// The type it is sent as: its own, or the one a value of jiff's converts to.
    type Sent;
    /// The value within `limit`, or what the type keeps that this one is past.
    fn fit(self, limit: Limit) -> Result<Self::Sent, String>;
}

impl<T: Fit> Fit for Option<T> {
    type Sent = Option<T::Sent>;
    fn fit(self, limit: Limit) -> Result<Self::Sent, String> {
        self.map(|v| v.fit(limit)).transpose()
    }
}

impl<T: Fit> Fit for Vec<T> {
    type Sent = Vec<T::Sent>;
    fn fit(self, limit: Limit) -> Result<Self::Sent, String> {
        self.into_iter().map(|v| v.fit(limit)).collect()
    }
}

/// The member `name` of a structured parameter, within `limit`.
#[doc(hidden)]
pub fn fit_member<T: Fit + Clone, E: serde::ser::Error>(name: &str, limit: Limit, value: &T) -> Result<T::Sent, E> {
    value.clone().fit(limit).map_err(|why| E::custom(format!("the member {name} {why}")))
}

/// A parameter within the type its cast writes, or why it is not, which binding it gives.
#[doc(hidden)]
pub struct Fitted<T>(Result<T, String>);

/// The parameter `name`, within `limit`.
#[doc(hidden)]
pub fn fit_param<T: Fit>(name: &str, limit: Limit, value: T) -> Fitted<T::Sent> {
    Fitted(value.fit(limit).map_err(|why| format!("the parameter {name} {why}")))
}

#[cfg(feature = "_sqlx")]
mod on_sqlx {
    use super::Fitted;
    use crate::sqlx;
    use crate::__private::ArgumentBuffer;

    impl<DB: sqlx::Database, T: sqlx::Type<DB>> sqlx::Type<DB> for Fitted<T> {
        fn type_info() -> DB::TypeInfo {
            T::type_info()
        }

        fn compatible(ty: &DB::TypeInfo) -> bool {
            T::compatible(ty)
        }
    }

    impl<'q, DB: sqlx::Database, T: sqlx::Encode<'q, DB>> sqlx::Encode<'q, DB> for Fitted<T> {
        fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, DB>) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
            match &self.0 {
                Ok(value) => value.encode_by_ref(buf),
                Err(why) => Err(why.clone().into()),
            }
        }

        fn produces(&self) -> Option<DB::TypeInfo> {
            self.0.as_ref().ok().and_then(|value| value.produces())
        }
    }
}

/// Refuses the decimal `text` where a type of `precision` digits, `scale` of them after the point, would
/// round it or can't hold it, and text whose digits it can't count. `NaN` and the infinities are the database's
/// to take.
pub(crate) fn digits(text: &str, precision: u32, scale: i32) -> Result<(), String> {
    let unsigned = text.trim_start_matches(['+', '-']);
    let (number, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let (Ok(exponent), true) = (exponent.parse::<i64>(), whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit())) else {
        let special = ["nan", "inf", "infinity"].iter().any(|name| unsigned.eq_ignore_ascii_case(name));
        return if special { Ok(()) } else { Err(format!("holds {text}, which is no plain decimal, as 12.5 is")) };
    };
    let written = format!("{whole}{fraction}");
    let kept = written.trim_start_matches('0');
    // How many digits stand before the point, fewer than none where zeros follow it.
    let before = whole.len() as i128 + i128::from(exponent) - (written.len() - kept.len()) as i128;
    let after = kept.trim_end_matches('0').len() as i128 - before;
    let scale = i128::from(scale);
    // As one would write it: a decimal read from a wide column has zeros to its scale.
    let text = if number.contains('.') && number.len() == unsigned.len() { text.trim_end_matches('0').trim_end_matches('.') } else { text };
    let count = |n: i128| if n == 1 { "1 digit".to_string() } else { format!("{n} digits") };
    if kept.is_empty() {
        Ok(())
    } else if after > scale {
        Err(format!("keeps {} after the point, so {text} would be rounded", count(scale)))
    } else if before > i128::from(precision) - scale {
        Err(format!("holds {}, {scale} of them after the point, so {text} is too large", count(i128::from(precision))))
    } else {
        Ok(())
    }
}

/// Refuses `text` where a type holds less, as the database would cut its end off.
fn length(text: &str, limit: Limit) -> Result<(), String> {
    let (most, bytes) = match limit {
        Limit::Length { most, bytes } => (most, bytes),
        // Postgres reads a backslash and three octal digits as the byte they number.
        Limit::Char if !matches!(text.as_bytes(), [b'\\', b'0'..=b'3', b'0'..=b'7', b'0'..=b'7']) => (1, true),
        _ => return Ok(()),
    };
    let held = if bytes { text.len() } else { text.chars().count() } as u64;
    let what = if bytes { "byte" } else { "character" };
    let s = if most == 1 { "" } else { "s" };
    if held > most { Err(format!("holds {most} {what}{s}, and this one has {held}")) } else { Ok(()) }
}

fn bytes(held: usize, most: u64, exact: bool) -> Result<(), String> {
    let (held, s) = (held as u64, if most == 1 { "" } else { "s" });
    if held > most || exact && held < most { Err(format!("holds {}{most} byte{s}, and this one has {held}", if exact { "exactly " } else { "" })) } else { Ok(()) }
}

/// Refuses a year MySQL would store as another, or as NULL.
fn year(year: i64) -> Result<(), String> {
    if year == 0 || (1901..=2155).contains(&year) { Ok(()) } else { Err(format!("holds 0 and the years 1901 to 2155, and this one is {year}")) }
}

/// MySQL's `YEAR`.
impl Fit for u16 {
    type Sent = Self;
    fn fit(self, limit: Limit) -> Result<Self, String> {
        match limit {
            Limit::Year => year(self.into()).map(|()| self),
            _ => Ok(self),
        }
    }
}

impl Fit for String {
    type Sent = Self;
    fn fit(self, limit: Limit) -> Result<Self, String> {
        length(&self, limit).map(|()| self)
    }
}

impl Fit for &str {
    type Sent = Self;
    fn fit(self, limit: Limit) -> Result<Self, String> {
        length(self, limit).map(|()| self)
    }
}

/// Bytes, as MySQL's `binary(16)` holds them.
impl Fit for Vec<u8> {
    type Sent = Self;
    fn fit(self, limit: Limit) -> Result<Self, String> {
        match limit {
            Limit::Bytes { most, exact } => bytes(self.len(), most, exact).map(|()| self),
            _ => Ok(self),
        }
    }
}

/// `nanoseconds` of a second cut to `digits` digits. chrono counts a leap second's on from a billion.
#[cfg(any(feature = "chrono", feature = "_time"))]
fn cut(nanoseconds: u32, digits: u32) -> u32 {
    nanoseconds - nanoseconds % 10u32.pow(9 - digits.min(9))
}

/// A decimal's [`Fit`], and that of a time, by the fraction of a second it holds.
#[cfg(any(feature = "rust_decimal", feature = "bigdecimal", feature = "chrono", feature = "_time"))]
macro_rules! fits {
    ($ty:ty, digits) => {
        impl Fit for $ty {
            type Sent = Self;
            fn fit(self, limit: Limit) -> Result<Self, String> {
                match limit {
                    Limit::Digits { precision, scale } => digits(&self.to_string(), precision, scale).map(|()| self),
                    _ => Ok(self),
                }
            }
        }
    };
    ($ty:ty, |$value:ident, $digits:ident| $cut:expr) => {
        impl Fit for $ty {
            type Sent = Self;
            fn fit(self, limit: Limit) -> Result<Self, String> {
                let $value = self;
                match limit {
                    Limit::Fraction($digits) => $cut,
                    _ => Ok($value),
                }
            }
        }
    };
}

#[cfg(feature = "rust_decimal")]
fits!(rust_decimal::Decimal, digits);
#[cfg(feature = "bigdecimal")]
fits!(bigdecimal::BigDecimal, digits);

#[cfg(feature = "chrono")]
mod with_chrono {
    use super::{cut, Fit, Limit};
    use ::chrono::{DateTime, NaiveDateTime, NaiveTime, Timelike, Utc};

    const HELD: &str = "is no time chrono holds";
    fits!(NaiveTime, |v, digits| v.with_nanosecond(cut(v.nanosecond(), digits)).ok_or_else(|| HELD.into()));
    fits!(NaiveDateTime, |v, digits| v.with_nanosecond(cut(v.nanosecond(), digits)).ok_or_else(|| HELD.into()));
    fits!(DateTime<Utc>, |v, digits| v.with_nanosecond(cut(v.nanosecond(), digits)).ok_or_else(|| HELD.into()));
}

#[cfg(feature = "_time")]
mod with_time {
    use super::{cut, Fit, Limit};
    use ::time::{OffsetDateTime, PrimitiveDateTime, Time};

    fits!(Time, |v, digits| v.replace_nanosecond(cut(v.nanosecond(), digits)).map_err(|e| e.to_string()));
    fits!(PrimitiveDateTime, |v, digits| v.replace_nanosecond(cut(v.nanosecond(), digits)).map_err(|e| e.to_string()));
    fits!(OffsetDateTime, |v, digits| v.replace_nanosecond(cut(v.nanosecond(), digits)).map_err(|e| e.to_string()));
}

/// jiff's values, each sent as the value it converts to.
#[cfg(feature = "jiff")]
mod with_jiff {
    use super::{Fit, Limit};
    use crate::jiff_codec::{Jiff, ViaTime};

    macro_rules! fits_via_time {
        ($($ty:ty),+) => {
            $(
                impl Fit for $ty {
                    type Sent = <$ty as ViaTime>::Time;
                    fn fit(self, limit: Limit) -> Result<Self::Sent, String> {
                        Jiff(self).fit(limit)
                    }
                }
            )+
        };
    }

    fits_via_time!(::jiff::civil::Time, ::jiff::civil::DateTime, ::jiff::Timestamp);
    #[cfg(feature = "postgres")]
    fits_via_time!(::jiff::Span, crate::pg_types::PgTimeTz<::jiff::civil::Time, ::jiff::tz::Offset>);
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    fits_via_time!(crate::sqlx::postgres::types::PgTimeTz<::jiff::civil::Time, ::jiff::tz::Offset>);
    #[cfg(feature = "mysql")]
    fits_via_time!(::jiff::SignedDuration);

    impl<T: ViaTime<Time: Fit>> Fit for Jiff<T> {
        type Sent = <T::Time as Fit>::Sent;
        fn fit(self, limit: Limit) -> Result<Self::Sent, String> {
            self.0.to_time().map_err(|e| e.to_string())?.fit(limit)
        }
    }
}

#[cfg(feature = "postgres")]
mod with_postgres {
    use super::{Fit, Limit};
    use std::ops::Bound;

    /// The types of `$types`, which has the fields of [`crate::pg_types`]'s.
    macro_rules! pg_values {
        ($driver:ident, $($types:tt)*) => {
            mod $driver {
                use super::{Bound, Fit, Limit};
                use $($types)*::{PgInterval, PgRange};
                #[cfg(any(feature = "chrono", feature = "_time"))]
                use $($types)*::PgTimeTz;

                impl Fit for PgInterval {
                    type Sent = Self;
                    fn fit(self, limit: Limit) -> Result<Self, String> {
                        // The two that stand for the infinities, which have no fraction to cut.
                        let infinite = [(i32::MAX, i32::MAX, i64::MAX), (i32::MIN, i32::MIN, i64::MIN)].contains(&(self.months, self.days, self.microseconds));
                        Ok(match limit {
                            Limit::Fraction(digits) if !infinite => PgInterval { microseconds: self.microseconds - self.microseconds % 10i64.pow(6 - digits.min(6)), ..self },
                            _ => self,
                        })
                    }
                }

                #[cfg(feature = "chrono")]
                impl Fit for PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset> {
                    type Sent = Self;
                    fn fit(self, limit: Limit) -> Result<Self, String> {
                        Ok(Self { time: self.time.fit(limit)?, offset: self.offset })
                    }
                }

                #[cfg(feature = "_time")]
                impl Fit for PgTimeTz<::time::Time, ::time::UtcOffset> {
                    type Sent = Self;
                    fn fit(self, limit: Limit) -> Result<Self, String> {
                        Ok(Self { time: self.time.fit(limit)?, offset: self.offset })
                    }
                }

                impl<T: Fit> Fit for PgRange<T> {
                    type Sent = PgRange<T::Sent>;
                    fn fit(self, limit: Limit) -> Result<Self::Sent, String> {
                        let bound = |bound| {
                            Ok::<_, String>(match bound {
                                Bound::Included(v) => Bound::Included(T::fit(v, limit)?),
                                Bound::Excluded(v) => Bound::Excluded(T::fit(v, limit)?),
                                Bound::Unbounded => Bound::Unbounded,
                            })
                        };
                        Ok(PgRange { start: bound(self.start)?, end: bound(self.end)? })
                    }
                }
            }
        };
    }
    #[cfg(feature = "_sqlx")]
    pg_values!(of_sqlx, crate::sqlx::postgres::types);
    pg_values!(of_reylo, crate::pg_types);
}

#[cfg(feature = "mysql")]
impl Fit for crate::sqlx::mysql::types::MySqlTime {
    type Sent = Self;
    fn fit(self, limit: Limit) -> Result<Self, String> {
        use crate::sqlx::mysql::types::{MySqlTime, MySqlTimeError};
        let Limit::Fraction(digits) = limit else { return Ok(self) };
        let microseconds = self.microseconds() - self.microseconds() % 10u32.pow(6 - digits.min(6));
        match MySqlTime::new(self.sign(), self.hours(), self.minutes(), self.seconds(), microseconds) {
            Err(MySqlTimeError::NegativeZero) => Ok(MySqlTime::ZERO),
            time => time.map_err(|e| e.to_string()),
        }
    }
}

/// `text`, the JSON a crate's own type wrote for a member, within `limit`: borrowed where nothing in it was cut.
pub(crate) fn fit_json(text: &str, limit: Limit) -> Result<Cow<'_, str>, String> {
    let read = |e: serde_json::Error| e.to_string();
    match (text.as_bytes().first(), limit) {
        (Some(b'['), _) => {
            let items: Vec<&RawValue> = serde_json::from_str(text).map_err(read)?;
            let items = items.into_iter().map(|item| fit_json(item.get(), limit)).collect::<Result<Vec<_>, _>>()?;
            Ok(if items.iter().any(|item| matches!(item, Cow::Owned(_))) { format!("[{}]", items.join(",")).into() } else { text.into() })
        }
        (Some(b'{'), Limit::Fields(fields)) => {
            let object = entries(text)?;
            let mut cut = false;
            let mut members = Vec::with_capacity(object.len());
            for (name, value) in &object {
                let value = match fields.iter().find(|(field, _)| field == name) {
                    Some((_, limit)) => fit_json(value.get(), *limit).map_err(|why| format!("holds a {name} that {why}"))?,
                    None => value.get().into(),
                };
                cut |= matches!(value, Cow::Owned(_));
                members.push(format!("{}:{value}", serde_json::to_string(name).map_err(read)?));
            }
            Ok(if cut { format!("{{{}}}", members.join(",")).into() } else { text.into() })
        }
        // The database's own text for a composite, whose fields can't be told apart here.
        (Some(b'"'), Limit::Fields(_)) => Err("is a composite written as text, whose fields can't be checked: write it as a JSON object".to_string()),
        (Some(b'"'), Limit::Fraction(kept)) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            Ok(match cut_text(&written, kept as usize)? {
                Some(cut) => serde_json::to_string(&cut).map_err(read)?.into(),
                None => text.into(),
            })
        }
        // An interval in seconds.
        (Some(b'-' | b'0'..=b'9'), Limit::Fraction(kept)) => Ok(cut_text(text, kept as usize)?.map_or(text.into(), Cow::Owned)),
        (Some(b'"'), Limit::Digits { precision, scale }) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            digits(written.trim(), precision, scale).map(|()| text.into())
        }
        // As the statement takes bytes inside a row, two hexadecimal digits each.
        (Some(b'"'), Limit::Bytes { most, exact }) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            if written.len() % 2 != 0 || !written.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("holds bytes, which a row takes as two hexadecimal digits each".to_string());
            }
            bytes(written.len() / 2, most, exact).map(|()| text.into())
        }
        (Some(b'-' | b'0'..=b'9'), Limit::Year) => year(serde_json::from_str(text).map_err(read)?).map(|()| text.into()),
        (Some(b'"'), Limit::Year) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            year(written.trim().parse().map_err(|_| format!("holds a year, which {written} isn't"))?).map(|()| text.into())
        }
        // MySQL reads `true` as 1, the year 2001.
        (Some(b't' | b'f' | b'{'), Limit::Year) => Err(format!("holds a year, which {text} isn't")),
        (Some(b'-' | b'0'..=b'9'), Limit::Money) => digits(text, 19, 2).map(|()| text.into()),
        // An amount as Postgres prints one, `$1,234.50` or `($5.00)`, or as plain digits.
        (Some(b'"'), Limit::Money) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            let past = written.rsplit_once('.').and_then(|(_, cents)| cents.get(2..));
            if past.is_some_and(|past| past.bytes().take_while(u8::is_ascii_digit).any(|b| b != b'0')) {
                return Err(format!("keeps 2 digits after the point, so {written} would be rounded"));
            }
            Ok(text.into())
        }
        (Some(b'"'), Limit::Length { .. } | Limit::Char) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            length(&written, limit).map(|()| text.into())
        }
        // As text, since MySQL reads a number inside JSON as a double.
        (Some(b'-' | b'0'..=b'9'), Limit::Digits { precision, scale }) => digits(text, precision, scale).map(|()| format!("\"{text}\"").into()),
        _ => Ok(text.into()),
    }
}

/// A time's text with each fraction of a second in it cut to `kept` digits, where one holds more: a clock's
/// (`23:59:59.9996`), an ISO 8601 duration's (`PT1.9996S`) or a bare number of seconds. Any other fraction of as
/// many digits, as one of a day, is refused.
fn cut_text(text: &str, kept: usize) -> Result<Option<String>, String> {
    let digit = |b: &u8| b.is_ascii_digit();
    let (mut cut, mut rest) = (String::new(), text);
    while let Some((before, after)) = rest.split_once('.') {
        let (fraction, next) = after.split_at(after.bytes().take_while(digit).count());
        cut.push_str(before);
        if fraction.len() <= kept || fraction[kept..].bytes().all(|b| b == b'0') {
            cut.push('.');
            cut.push_str(fraction);
        } else {
            let clock = matches!(before.as_bytes(), [.., b':', a, b] if digit(a) && digit(b));
            let bare = next.is_empty() && before.trim_start_matches(['+', '-']).bytes().all(|b| digit(&b));
            if !clock && !bare && !next.starts_with('S') {
                return Err(format!("keeps {kept} digits of a second, to which {text} can't be cut: write its seconds as 00:00:01.5"));
            }
            // The point stays: without it Postgres reads the minutes and seconds `59:59` as hours and minutes.
            cut.push('.');
            cut.push_str(if kept == 0 { "0" } else { &fraction[..kept] });
        }
        rest = next;
    }
    cut.push_str(rest);
    Ok((cut != text).then_some(cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decimal_one_digit_past_its_type_is_refused() {
        let held = |text: &str, precision, scale| digits(text, precision, scale);
        for text in ["9999999999.99", "-9999999999.99", "0.010", "1.500000", "0", "-0.00", "1e9", "12E-2", "NaN", "-Infinity", "0.0000e5", "0e9223372036854775807", "1e-0"] {
            assert_eq!(held(text, 12, 2), Ok(()), "{text}");
        }
        for text in ["1.005", "-0.001", "1e-3", "0.30000000000000004"] {
            assert_eq!(held(text, 12, 2), Err(format!("keeps 2 digits after the point, so {text} would be rounded")));
        }
        for text in ["10000000000", "1e10", "-12345678901.5"] {
            assert_eq!(held(text, 12, 2), Err(format!("holds 12 digits, 2 of them after the point, so {text} is too large")));
        }
        assert_eq!(held("10000000000.000", 12, 2), held("10000000000", 12, 2));
        assert!(held("1e9223372036854775807", 12, 2).is_err() && held("1e-9223372036854775808", 12, 2).is_err());
        for text in ["{1.005,2}", "1_000.005", "12,5", "1e99999999999999999999"] {
            assert_eq!(held(text, 12, 2), Err(format!("holds {text}, which is no plain decimal, as 12.5 is")));
        }
        // A scale past the precision, and one below zero, which Postgres 15 takes.
        assert_eq!((held("0.0099", 2, 4), held("0.0100", 2, 4).is_err()), (Ok(()), true));
        assert_eq!((held("99900", 3, -2), held("150", 3, -2).is_err(), held("100000", 3, -2).is_err()), (Ok(()), true, true));
        assert_eq!(held("1.05", 2, 1), Err("keeps 1 digit after the point, so 1.05 would be rounded".into()));
    }

    #[test]
    fn a_year_mysql_would_change_is_refused() {
        for held in [0u16, 1901, 2026, 2155] {
            assert_eq!(held.fit(Limit::Year), Ok(held));
            assert!(fit_json(&held.to_string(), Limit::Year).is_ok() && fit_json(&format!("\"{held}\""), Limit::Year).is_ok());
        }
        for changed in [1u16, 26, 99, 100, 1900, 2156, 9999] {
            assert_eq!(changed.fit(Limit::Year), Err(format!("holds 0 and the years 1901 to 2155, and this one is {changed}")));
            assert!(fit_json(&changed.to_string(), Limit::Year).is_err() && fit_json(&format!("\"{changed}\""), Limit::Year).is_err());
        }
        assert!(fit_json("-1", Limit::Year).is_err() && fit_json("2026.5", Limit::Year).is_err() && fit_json("\"this year\"", Limit::Year).is_err() && fit_json("true", Limit::Year).is_err());
        assert_eq!(fit_json("null", Limit::Year).unwrap(), "null");
    }

    #[test]
    fn a_text_past_its_length_is_refused() {
        let held = |text: &str, limit| text.fit(limit).map(str::to_string).map_err(|why| (why, text.len()));
        let four = Limit::Length { most: 4, bytes: false };
        assert_eq!((held("é😀éé", four), held("ABCD ", four)), (Ok("é😀éé".into()), Err(("holds 4 characters, and this one has 5".into(), 5))));
        assert_eq!(held("éé", Limit::Length { most: 3, bytes: true }).unwrap_err().0, "holds 3 bytes, and this one has 4");
        assert!(["", "a", r"\200"].iter().all(|text| held(text, Limit::Char).is_ok()) && held(r"\501", Limit::Char).is_err());
        assert_eq!((held("ab", Limit::Char).unwrap_err().0, held("é", Limit::Char).is_err()), ("holds 1 byte, and this one has 2".into(), true));
        let two = |held: &[u8], exact| held.to_vec().fit(Limit::Bytes { most: 2, exact }).map_err(|why| why.to_string());
        assert_eq!((two(&[1, 2, 3], false), two(&[1], false)), (Err("holds 2 bytes, and this one has 3".into()), Ok(vec![1])));
        // MySQL would add a zero byte.
        assert_eq!((two(&[1], true), two(&[1, 2], true)), (Err("holds exactly 2 bytes, and this one has 1".into()), Ok(vec![1, 2])));
        assert_eq!(vec![Some("a".to_string()), None].fit(four), Ok(vec![Some("a".into()), None]));
        // Its own characters, not the ones JSON escapes them with.
        let pair = Limit::Bytes { most: 2, exact: true };
        assert!(fit_json(r#""01ff""#, pair).is_ok() && [r#""01""#, r#""12345""#, r#""01zz""#].iter().all(|text| fit_json(text, pair).is_err()));
        assert!(fit_json(r#""\u00e9\n\"\\""#, four).is_ok() && fit_json(r#"["ABCD","ABCD "]"#, four).is_err());
    }

    #[test]
    fn the_json_a_crates_own_type_writes_is_held_to_the_same_limits() {
        let sent = |json: &str, limit| fit_json(json, limit).map(Cow::into_owned);
        let cents = Limit::Digits { precision: 6, scale: 2 };
        assert_eq!(sent(r#"["1.10",2.2,null]"#, cents).unwrap(), r#"["1.10","2.2",null]"#);
        assert!(sent(r#"["1.10",[2.225]]"#, cents).unwrap_err().ends_with("so 2.225 would be rounded"));
        for text in ["19.99", "\"$1,234.50\"", "\"(0.010)\"", "-3", "\"1.990 \""] {
            assert_eq!(sent(text, Limit::Money).as_deref(), Ok(text));
        }
        for text in ["19.995", "1e-6", "\"$1,234.505\"", "\"(0.001)\"", "\"19.99\\u0035\""] {
            assert!(sent(text, Limit::Money).unwrap_err().ends_with("would be rounded"));
        }
        let millis = Limit::Fraction(3);
        for (given, kept) in [
            ("2026-12-31T23:59:59.9996Z", "2026-12-31T23:59:59.999Z"),
            ("2026-12-31 23:59:59.9996+01:00", "2026-12-31 23:59:59.999+01:00"),
            ("23:59:59.9996", "23:59:59.999"),
            ("PT1.9996S", "PT1.999S"),
            ("23:59:59.5", "23:59:59.5"),
            ("2026.12.31 23:59:59.9996", "2026.12.31 23:59:59.999"),
            ("PT0.5M1.9996S", "PT0.5M1.999S"),
            ("[2026-12-31 23:59:59.9996,2027-01-01 00:00:00.0006)", "[2026-12-31 23:59:59.999,2027-01-01 00:00:00.000)"),
            ("-1.999600000", "-1.999"),
            ("1.500000000", "1.500000000"),
            ("1.5 days", "1.5 days"),
        ] {
            assert_eq!(sent(&format!("[\"{given}\"]"), millis).unwrap(), format!("[\"{kept}\"]"));
        }
        assert_eq!((sent("\"59:59.9996\"", Limit::Fraction(0)), sent("1.9996", millis)), (Ok("\"59:59.0\"".into()), Ok("1.999".into())));
        for text in ["1.99999 days", "20261231T235959.9996"] {
            assert_eq!(sent(&format!("\"{text}\""), millis), Err(format!("keeps 3 digits of a second, to which {text} can't be cut: write its seconds as 00:00:01.5")));
        }
        let line = Limit::Fields(&[("at", Limit::Fraction(0)), ("price", Limit::Digits { precision: 4, scale: 1 })]);
        assert_eq!(sent(r#"{"at":"00:00:01.5","n":1.55,"price":2.5}"#, line).unwrap(), r#"{"at":"00:00:01.0","n":1.55,"price":"2.5"}"#);
        assert!(sent(r#""(1.55,\"2026-12-31 23:59:59.9\")""#, line).unwrap_err().starts_with("is a composite written as text"));
        assert_eq!(sent(r#"{"price":2.55}"#, line).unwrap_err(), "holds a price that keeps 1 digit after the point, so 2.55 would be rounded");
    }

    #[cfg(feature = "chrono")]
    #[test]
    fn a_chrono_time_is_cut_to_an_earlier_one() {
        use ::chrono::{NaiveDate, NaiveTime};
        let day = NaiveDate::from_ymd_opt(1999, 12, 31).unwrap();
        let last = day.and_hms_nano_opt(23, 59, 59, 999_999_999).unwrap();
        assert_eq!(last.fit(Limit::Fraction(3)), Ok(day.and_hms_milli_opt(23, 59, 59, 999).unwrap()));
        assert_eq!(last.and_utc().fit(Limit::Fraction(0)), Ok(day.and_hms_opt(23, 59, 59).unwrap().and_utc()));
        let leap = NaiveTime::from_hms_nano_opt(23, 59, 59, 1_999_600_000).unwrap();
        assert_eq!(leap.fit(Limit::Fraction(3)), Ok(NaiveTime::from_hms_nano_opt(23, 59, 59, 1_999_000_000).unwrap()));
    }

    #[cfg(feature = "jiff")]
    #[test]
    fn a_jiff_time_is_cut_to_an_earlier_one() {
        use ::jiff::civil::date;
        let last = date(1999, 12, 31).at(23, 59, 59, 999_999_999);
        assert_eq!(last.fit(Limit::Fraction(3)).unwrap().to_string(), "1999-12-31 23:59:59.999");
        let instant = ::jiff::tz::Offset::UTC.to_timestamp(last).unwrap();
        assert_eq!(vec![Some(instant), None].fit(Limit::Fraction(0)).unwrap()[0].unwrap().unix_timestamp_nanos(), 946_684_799_000_000_000);
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn an_interval_is_cut_toward_zero_and_an_infinite_one_is_left() {
        use crate::pg_types::PgInterval;
        let of = |microseconds| PgInterval { months: 1, days: -1, microseconds };
        assert_eq!(of(1_999_600).fit(Limit::Fraction(3)), Ok(of(1_999_000)));
        assert_eq!(of(-1_999_600).fit(Limit::Fraction(0)), Ok(of(-1_000_000)));
        let infinity = PgInterval { months: i32::MAX, days: i32::MAX, microseconds: i64::MAX };
        assert_eq!(infinity.fit(Limit::Fraction(0)), Ok(infinity));
    }

    #[cfg(feature = "mysql")]
    #[test]
    fn a_mysql_time_is_cut_toward_zero() {
        use crate::sqlx::mysql::types::{MySqlTime, MySqlTimeSign};
        let of = |sign, seconds, microseconds| MySqlTime::new(sign, 0, 0, seconds, microseconds).unwrap();
        assert_eq!(of(MySqlTimeSign::Negative, 59, 999_600).fit(Limit::Fraction(3)), Ok(of(MySqlTimeSign::Negative, 59, 999_000)));
        assert_eq!(of(MySqlTimeSign::Negative, 0, 999_600).fit(Limit::Fraction(0)), Ok(MySqlTime::ZERO));
    }
}
