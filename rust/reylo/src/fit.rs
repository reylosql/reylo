//! [`Fit`]: a value held to the type its statement writes for it, in a structured parameter's column
//! list (`balance numeric(12,2)`) or in a cast Reylo writes as the database's own (MySQL's
//! `:at::datetime(3)`). The database would round one that is finer, with no error. So a decimal is
//! refused, and a time is cut to the digits the type keeps, never rounded up to a later one.

use crate::sqlx;
use crate::__private::ArgumentBuffer;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// What the type written for a value holds.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    /// A decimal of `precision` digits, `scale` of them after the point.
    Digits { precision: u32, scale: i32 },
    /// A time that keeps this many digits after its seconds.
    Fraction(u32),
    /// A composite, by those of its fields that have a limit.
    Fields(&'static [(&'static str, Limit)]),
}

/// A value of a type whose limits a statement can write.
#[doc(hidden)]
pub trait Fit: Sized {
    /// The value within `limit`, or what the type keeps that this one is past.
    fn fit(self, limit: Limit) -> Result<Self, String>;
}

impl<T: Fit> Fit for Option<T> {
    fn fit(self, limit: Limit) -> Result<Self, String> {
        self.map(|v| v.fit(limit)).transpose()
    }
}

impl<T: Fit> Fit for Vec<T> {
    fn fit(self, limit: Limit) -> Result<Self, String> {
        self.into_iter().map(|v| v.fit(limit)).collect()
    }
}

/// The member `name` of a structured parameter, within `limit`.
#[doc(hidden)]
pub fn fit_member<T: Fit + Clone, E: serde::ser::Error>(name: &str, limit: Limit, value: &T) -> Result<T, E> {
    value.clone().fit(limit).map_err(|why| E::custom(format!("the member {name} {why}")))
}

/// A parameter within the type its cast writes, or why it is not, which binding it gives.
#[doc(hidden)]
pub struct Fitted<T>(Result<T, String>);

/// The parameter `name`, within `limit`.
#[doc(hidden)]
pub fn fit_param<T: Fit>(name: &str, limit: Limit, value: T) -> Fitted<T> {
    Fitted(value.fit(limit).map_err(|why| format!("the parameter {name} {why}")))
}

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

/// Refuses the decimal `text` where a type of `precision` digits, `scale` of them after the point, would
/// round it or can't hold it. Text that is no plain decimal, as `NaN`, is left to the database.
fn digits(text: &str, precision: u32, scale: i32) -> Result<(), String> {
    let unsigned = text.trim_start_matches(['+', '-']);
    let (number, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let (Ok(exponent), true) = (exponent.parse::<i64>(), whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit())) else { return Ok(()) };
    let written = format!("{whole}{fraction}");
    let kept = written.trim_start_matches('0');
    // How many digits stand before the point, fewer than none where zeros follow it.
    let before = whole.len() as i64 + exponent - (written.len() - kept.len()) as i64;
    let after = kept.trim_end_matches('0').len() as i64 - before;
    let scale = i64::from(scale);
    // As one would write it: a decimal read from a wide column has zeros to its scale.
    let text = if number.contains('.') && number.len() == unsigned.len() { text.trim_end_matches('0').trim_end_matches('.') } else { text };
    let count = |n: i64| if n == 1 { "1 digit".to_string() } else { format!("{n} digits") };
    if kept.is_empty() {
        Ok(())
    } else if after > scale {
        Err(format!("keeps {} after the point, so {text} would be rounded", count(scale)))
    } else if before > i64::from(precision) - scale {
        Err(format!("holds {}, {scale} of them after the point, so {text} is too large", count(i64::from(precision))))
    } else {
        Ok(())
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

/// jiff's values, each as the value of sqlx's it converts to.
#[cfg(feature = "jiff")]
mod with_jiff {
    use super::{Fit, Limit};
    use crate::jiff_codec::{Jiff, ViaTime};

    fn via_time<T: ViaTime<Time: Fit>>(value: T, limit: Limit) -> Result<T, String> {
        let time = value.to_time().map_err(|e| e.to_string())?.fit(limit)?;
        T::from_time(time).map_err(|e| e.to_string())
    }

    macro_rules! fits_via_time {
        ($($ty:ty),+) => {
            $(
                impl Fit for $ty {
                    fn fit(self, limit: Limit) -> Result<Self, String> {
                        via_time(self, limit)
                    }
                }
            )+
        };
    }

    fits_via_time!(::jiff::civil::Time, ::jiff::civil::DateTime, ::jiff::Timestamp);
    #[cfg(feature = "postgres")]
    fits_via_time!(::jiff::Span);
    #[cfg(feature = "mysql")]
    fits_via_time!(::jiff::SignedDuration);

    impl<T: Fit> Fit for Jiff<T> {
        fn fit(self, limit: Limit) -> Result<Self, String> {
            self.0.fit(limit).map(Jiff)
        }
    }
}

#[cfg(feature = "postgres")]
mod with_postgres {
    use super::{Fit, Limit};
    #[cfg(any(feature = "chrono", feature = "_time"))]
    use crate::sqlx::postgres::types::PgTimeTz;
    use crate::sqlx::postgres::types::{PgInterval, PgRange};
    use std::ops::Bound;

    impl Fit for PgInterval {
        fn fit(self, limit: Limit) -> Result<Self, String> {
            // The two that stand for the infinities, which have no fraction to cut.
            let infinite = [(i32::MAX, i32::MAX, i64::MAX), (i32::MIN, i32::MIN, i64::MIN)].contains(&(self.months, self.days, self.microseconds));
            Ok(match limit {
                Limit::Fraction(digits) if !infinite => PgInterval { microseconds: self.microseconds - self.microseconds % 10i64.pow(6 - digits.min(6)), ..self },
                _ => self,
            })
        }
    }

    #[cfg(any(feature = "chrono", feature = "_time"))]
    impl<T: Fit, O> Fit for PgTimeTz<T, O> {
        fn fit(self, limit: Limit) -> Result<Self, String> {
            Ok(PgTimeTz { time: self.time.fit(limit)?, offset: self.offset })
        }
    }

    impl<T: Fit> Fit for PgRange<T> {
        fn fit(self, limit: Limit) -> Result<Self, String> {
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

#[cfg(feature = "mysql")]
impl Fit for sqlx::mysql::types::MySqlTime {
    fn fit(self, limit: Limit) -> Result<Self, String> {
        use sqlx::mysql::types::{MySqlTime, MySqlTimeError};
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
            let object: BTreeMap<String, &RawValue> = serde_json::from_str(text).map_err(read)?;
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
        (Some(b'"'), Limit::Fraction(kept)) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            Ok(match cut_text(&written, kept as usize) {
                Some(cut) => serde_json::to_string(&cut).map_err(read)?.into(),
                None => text.into(),
            })
        }
        (Some(b'"'), Limit::Digits { precision, scale }) => {
            let written: String = serde_json::from_str(text).map_err(read)?;
            digits(written.trim(), precision, scale).map(|()| text.into())
        }
        (Some(b'-' | b'0'..=b'9'), Limit::Digits { precision, scale }) => digits(text, precision, scale).map(|()| text.into()),
        _ => Ok(text.into()),
    }
}

/// A time's text with the fraction of its seconds cut to `kept` digits, where it holds more: a clock's
/// (`23:59:59.9996`) or an ISO 8601 duration's (`PT1.9996S`).
fn cut_text(text: &str, kept: usize) -> Option<String> {
    let (whole, rest) = text.split_once('.')?;
    let (fraction, after) = rest.split_at(rest.bytes().take_while(u8::is_ascii_digit).count());
    let seconds = after.starts_with('S') || whole.len() > 3 && whole.as_bytes()[whole.len() - 3] == b':';
    (seconds && fraction.len() > kept).then(|| match &fraction[..kept] {
        "" => format!("{whole}{after}"),
        kept => format!("{whole}.{kept}{after}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decimal_one_digit_past_its_type_is_refused() {
        let held = |text: &str, precision, scale| digits(text, precision, scale);
        for text in ["9999999999.99", "-9999999999.99", "0.010", "1.500000", "0", "-0.00", "1e9", "12E-2", "NaN", "Infinity", "0.0000e5"] {
            assert_eq!(held(text, 12, 2), Ok(()), "{text}");
        }
        for text in ["1.005", "-0.001", "1e-3", "0.30000000000000004"] {
            assert_eq!(held(text, 12, 2), Err(format!("keeps 2 digits after the point, so {text} would be rounded")));
        }
        for text in ["10000000000", "1e10", "-12345678901.5"] {
            assert_eq!(held(text, 12, 2), Err(format!("holds 12 digits, 2 of them after the point, so {text} is too large")));
        }
        assert_eq!(held("10000000000.000", 12, 2), held("10000000000", 12, 2));
        // A scale past the precision, and one below zero, which Postgres 15 takes.
        assert_eq!((held("0.0099", 2, 4), held("0.0100", 2, 4).is_err()), (Ok(()), true));
        assert_eq!((held("99900", 3, -2), held("150", 3, -2).is_err(), held("100000", 3, -2).is_err()), (Ok(()), true, true));
        assert_eq!(held("1.05", 2, 1), Err("keeps 1 digit after the point, so 1.05 would be rounded".into()));
    }

    #[test]
    fn the_json_a_crates_own_type_writes_is_held_to_the_same_limits() {
        let sent = |json: &str, limit| fit_json(json, limit).map(Cow::into_owned);
        let cents = Limit::Digits { precision: 6, scale: 2 };
        assert_eq!(sent(r#"["1.10",2.2,null]"#, cents).unwrap(), r#"["1.10",2.2,null]"#);
        assert!(sent(r#"["1.10",[2.225]]"#, cents).unwrap_err().ends_with("so 2.225 would be rounded"));
        let millis = Limit::Fraction(3);
        for (given, kept) in [
            ("2026-12-31T23:59:59.9996Z", "2026-12-31T23:59:59.999Z"),
            ("2026-12-31 23:59:59.9996+01:00", "2026-12-31 23:59:59.999+01:00"),
            ("23:59:59.9996", "23:59:59.999"),
            ("PT1.9996S", "PT1.999S"),
            ("23:59:59.5", "23:59:59.5"),
            ("1.99999 days", "1.99999 days"),
        ] {
            assert_eq!(sent(&format!("[\"{given}\"]"), millis).unwrap(), format!("[\"{kept}\"]"));
        }
        assert_eq!(sent("\"23:59:59.9996\"", Limit::Fraction(0)).unwrap(), "\"23:59:59\"");
        let line = Limit::Fields(&[("at", Limit::Fraction(0)), ("price", Limit::Digits { precision: 4, scale: 1 })]);
        assert_eq!(sent(r#"{"at":"00:00:01.5","n":1.55,"price":2.5}"#, line).unwrap(), r#"{"at":"00:00:01","n":1.55,"price":2.5}"#);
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
        assert_eq!(last.fit(Limit::Fraction(3)), Ok(date(1999, 12, 31).at(23, 59, 59, 999_000_000)));
        let instant = ::jiff::tz::Offset::UTC.to_timestamp(last).unwrap();
        assert_eq!(vec![Some(instant), None].fit(Limit::Fraction(0)).unwrap()[0].unwrap().to_string(), "1999-12-31T23:59:59Z");
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn an_interval_is_cut_toward_zero_and_an_infinite_one_is_left() {
        use crate::sqlx::postgres::types::PgInterval;
        let of = |microseconds| PgInterval { months: 1, days: -1, microseconds };
        assert_eq!(of(1_999_600).fit(Limit::Fraction(3)), Ok(of(1_999_000)));
        assert_eq!(of(-1_999_600).fit(Limit::Fraction(0)), Ok(of(-1_000_000)));
        let infinity = PgInterval { months: i32::MAX, days: i32::MAX, microseconds: i64::MAX };
        assert_eq!(infinity.clone().fit(Limit::Fraction(0)), Ok(infinity));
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
