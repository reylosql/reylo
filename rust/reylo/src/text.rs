//! A decimal, a date or a time as its text, where the project file asks for a `String` of one (`rust.codecs`).
//! It is the same text on every driver, and what TypeScript's `string` is: a decimal's digits with the zeros at
//! its end, a date or a time in ISO 8601, an instant in UTC, an interval as a duration. A text an app passes is
//! read before it's sent, so that what the database would read as another value, or round, is refused or cut.

use crate::fit::{Fit, Limit};
use crate::moment::{iso, Parts, AS_NEEDED};
#[cfg(feature = "postgres")]
use crate::moment::{clock_of, date_of, days, duration, interval, DAY};
use crate::BoxError;
use std::marker::PhantomData;

/// A value of the kind `K`, by its text.
#[doc(hidden)]
pub struct InText<K>(pub String, PhantomData<K>);

impl<K> InText<K> {
    pub fn new(text: impl Into<String>) -> Self {
        InText(text.into(), PhantomData)
    }
}

impl<K> Clone for InText<K> {
    fn clone(&self) -> Self {
        InText::new(self.0.clone())
    }
}

impl<K> std::fmt::Debug for InText<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl<K> PartialEq for InText<K> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

/// What a text is of.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Decimal,
    Date,
    Time,
    /// A time of day with its offset, Postgres's `timetz`.
    TimeTz,
    DateTime,
    Instant,
    /// A date and time with its offset, SQL Server's `datetimeoffset`.
    Zoned,
    /// Postgres's `interval`.
    Interval,
    /// MySQL's `TIME`, which runs past a day.
    Span,
}

/// A kind of value with a text, and how many digits of a second its text always has, or [`AS_NEEDED`].
#[doc(hidden)]
pub trait Kind {
    const IS: What;
    const DIGITS: u8 = AS_NEEDED;
}

macro_rules! kinds {
    ($($name:ident),*; $($timed:ident),*) => {
        $(#[doc(hidden)] pub struct $name;
        impl Kind for $name {
            const IS: What = What::$name;
        })*
        $(#[doc(hidden)] pub struct $timed<const DIGITS: u8>;
        impl<const DIGITS: u8> Kind for $timed<DIGITS> {
            const IS: What = What::$timed;
            const DIGITS: u8 = DIGITS;
        })*
    };
}
kinds!(Decimal, Date, TimeTz, Interval; Time, DateTime, Instant, Zoned, Span);

impl What {
    fn refuse(self, text: &str) -> BoxError {
        let like = match self {
            What::Decimal => "decimal, as 12.50 is",
            What::Date => "date, as 2026-12-29 is",
            What::Time => "time of day, as 10:11:12.5 is",
            What::TimeTz => "time of day with its offset, as 10:11:12.5+02:00 is",
            What::DateTime => "date and time with no offset, as 2026-12-29T10:11:12.5 is",
            What::Instant | What::Zoned => "date and time with its offset, as 2026-12-29T10:11:12.5Z is",
            What::Interval => "interval, as P1DT2H is",
            What::Span => "TIME, as 10:11:12.5 is",
        };
        format!("{text:?} is no {like}").into()
    }

    /// The parts of a date's or a time's text, an instant's in UTC. Where `zeros`, as in MySQL, a date's month or day
    /// may be none.
    pub(crate) fn parts(self, text: &str, zeros: bool) -> Result<Parts, BoxError> {
        let parts = iso(text).filter(|parts| parts.exist(zeros)).ok_or_else(|| self.refuse(text))?;
        Ok(match (self, parts) {
            (What::Date, Parts { date: Some(_), clock: None, east: None }) => parts,
            (What::Time, Parts { date: None, clock: Some(_), east: None }) => parts,
            (What::TimeTz, Parts { date: None, clock: Some(_), east: Some(_) }) => parts,
            // A date alone is its midnight, as every database reads it.
            (What::DateTime, Parts { date: Some(_), clock, east: None }) => Parts { clock: clock.or(Some((0, 0, 0, 0))), ..parts },
            // A date with no month or day has no day before or after it for an offset to move it to.
            (What::Instant, Parts { date: Some(_), clock: Some(_), east: Some(east) }) if east == 0 || parts.exist(false) => parts.utc(),
            (What::Zoned, Parts { date: Some(_), clock: Some(_), east: Some(_) }) => parts,
            _ => return Err(self.refuse(text)),
        })
    }

    /// The text of a date or a time, whose parts are this kind's.
    pub(crate) fn write(self, parts: Parts, digits: u8) -> Option<String> {
        let has = (parts.date.is_some(), parts.clock.is_some(), parts.east.is_some());
        let held = match self {
            What::Date => (true, false, false),
            What::Time => (false, true, false),
            What::TimeTz => (false, true, true),
            What::DateTime => (true, true, false),
            What::Instant | What::Zoned => (true, true, true),
            What::Decimal | What::Interval | What::Span => return None,
        };
        let (parts, zero) = if self == What::Instant { (parts.utc(), "Z") } else { (parts, "+00:00") };
        (has == held).then(|| {
            let text = parts.iso(zero, digits);
            // Postgres writes no minutes of an offset in whole hours.
            let hours = self == What::TimeTz && parts.east.is_some_and(|east| east % 3600 == 0);
            if hours { text.trim_end_matches(":00").to_owned() } else { text }
        })
    }

    /// `text` with no more than `digits` digits of a second. One that is no value of this kind stays as it is, for
    /// its writer to refuse: the fraction of `PT1.5H` is an hour's.
    fn cut(self, text: &str, digits: u32) -> String {
        let reads = match self {
            #[cfg(feature = "postgres")]
            What::Interval => {
                let parts = interval(text).filter(|_| !is_infinite(text));
                return parts.map_or_else(|| text.to_owned(), |(months, days, micros)| duration((months, days, micros - micros % 10i64.pow(6 - digits.min(6)))));
            }
            #[cfg(feature = "mysql")]
            What::Span => span(text).is_some(),
            _ => iso(text).is_some(),
        };
        let Some(at) = text.find('.').filter(|_| reads) else { return text.to_owned() };
        let (whole, rest) = text.split_at(at);
        let held = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
        let (kept, after) = (&rest[..1 + held.min(digits as usize)], &rest[1 + held..]);
        format!("{whole}{}{after}", if digits == 0 { "" } else { kept })
    }
}

#[cfg(feature = "postgres")]
fn is_infinite(text: &str) -> bool {
    matches!(text, "infinity" | "-infinity")
}

impl<K: Kind> Fit for InText<K> {
    type Sent = Self;
    fn fit(self, limit: Limit) -> Result<Self, String> {
        match limit {
            Limit::Digits { precision, scale } => crate::fit::digits(&self.0, precision, scale).map(|()| self),
            Limit::Fraction(digits) => Ok(InText::new(K::IS.cut(&self.0, digits))),
            _ => Ok(self),
        }
    }
}

/// What a member that a row of the crate's own writes as `text` is sent as, by its database's `sql`, within `limit`.
#[cfg(any(feature = "postgres", feature = "mysql"))]
fn member<K: Kind>(text: &str, limit: Option<Limit>, sql: impl Fn(What, &str) -> Result<String, BoxError>) -> Result<String, String> {
    let text = InText::<K>::new(text);
    let text = if let Some(limit) = limit { text.fit(limit)? } else { text };
    sql(K::IS, &text.0).map_err(|why| format!("can't be sent: {why}"))
}

/// A decimal's sign and its digits, the last so many of them after its point, from its text.
pub(crate) fn number(text: &str) -> Option<(bool, String, i64)> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (number, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let (whole, part) = number.split_once('.').unwrap_or((number, ""));
    let digits = format!("{whole}{part}");
    let written = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    written.then(|| Some((text.starts_with('-'), digits, part.len() as i64 - i64::from(exponent.parse::<i32>().ok()?))))?
}

/// A decimal's text with no exponent, for a database whose decimals hold `most` digits.
#[cfg(any(feature = "mysql", feature = "tiberius_0_13", feature = "clickhouse_0_15"))]
pub(crate) fn plain(text: &str, most: usize) -> Result<String, BoxError> {
    let (negative, digits, scale) = number(text).ok_or_else(|| What::Decimal.refuse(text))?;
    crate::exact::plain_digits(negative, &digits, scale, most).ok_or_else(|| format!("the database's decimals hold {most} digits, and this one has more").into())
}

#[cfg(feature = "postgres")]
#[doc(hidden)]
pub use postgres::pg_member;

#[cfg(feature = "postgres")]
mod postgres {
    use super::*;
    use crate::document;
    use crate::pg_binary::{write_numeric, PgBinary, PgType, PgWrite};
    use crate::pg_codecs::on_sqlx;
    use crate::structured::{interval_text, PgRangeText, PgWire, Wire};
    use serde::Serializer;

    /// 2000-01-01, from which Postgres counts its days and its microseconds.
    const DAY_2000: i64 = 730_119;

    /// The words Postgres writes for the numerics that are no number, and the sign of each's binary form.
    const SPECIAL: [(&str, u16); 3] = [("NaN", 0xC000), ("Infinity", 0xD000), ("-Infinity", 0xF000)];

    fn special(text: &str) -> Option<(&'static str, u16)> {
        SPECIAL.into_iter().find(|(name, _)| name.eq_ignore_ascii_case(text))
    }

    /// The text of a numeric's binary form: its base-10000 digits, with `scale` digits after the point.
    fn numeric(bytes: &[u8]) -> Result<String, BoxError> {
        let field = |at: usize| -> Result<u16, BoxError> { Ok(u16::from_be_bytes(bytes.get(at..at + 2).ok_or("a numeric shorter than its header")?.try_into()?)) };
        let (count, weight, sign, scale) = (i64::from(field(0)?), i64::from(field(2)? as i16), field(4)?, usize::from(field(6)?));
        if let Some((name, _)) = SPECIAL.into_iter().find(|(_, of)| *of == sign) {
            return Ok(name.into());
        }
        let group = |at: i64| if (0..count).contains(&at) { field(8 + 2 * at as usize) } else { Ok(0) };
        let mut out = String::from(if sign == 0 { "" } else { "-" });
        out.push_str(&group(if weight < 0 { -1 } else { 0 })?.to_string());
        for at in 1..=weight {
            out.push_str(&format!("{:04}", group(at)?));
        }
        if scale > 0 {
            let end = out.len() + 1 + scale;
            out.push('.');
            let mut at = weight + 1;
            while out.len() < end {
                out.push_str(&format!("{:04}", group(at)?));
                at += 1;
            }
            out.truncate(end);
        }
        Ok(out)
    }

    /// The text of a value of Postgres's in its binary form.
    fn read(is: What, digits: u8, bytes: &[u8]) -> Result<String, BoxError> {
        let long = |bytes: &[u8]| -> Result<i64, BoxError> { Ok(i64::from_be_bytes(bytes.try_into()?)) };
        let words = |most: bool, least: bool| if most { Some("infinity".to_owned()) } else { least.then(|| "-infinity".to_owned()) };
        let parts = match is {
            What::Decimal => return numeric(bytes),
            What::Interval => {
                let (micros, rest) = bytes.split_at_checked(8).ok_or("an interval of fewer bytes than its 16")?;
                let (days, months) = rest.split_at_checked(4).ok_or("an interval of fewer bytes than its 16")?;
                return Ok(duration((i32::from_be_bytes(months.try_into()?), i32::from_be_bytes(days.try_into()?), long(micros)?)));
            }
            What::Date => {
                let days = i32::from_be_bytes(bytes.try_into()?);
                if let Some(word) = words(days == i32::MAX, days == i32::MIN) {
                    return Ok(word);
                }
                Parts { date: Some(date_of(i64::from(days) + DAY_2000)), ..Parts::default() }
            }
            What::Time => Parts { clock: Some(clock_of(long(bytes)?)), ..Parts::default() },
            What::TimeTz => {
                let (micros, west) = bytes.split_at_checked(8).ok_or("a timetz of fewer bytes than its 12")?;
                Parts { clock: Some(clock_of(long(micros)?)), east: Some(-i32::from_be_bytes(west.try_into()?)), ..Parts::default() }
            }
            What::DateTime | What::Instant => {
                let micros = long(bytes)?;
                if let Some(word) = words(micros == i64::MAX, micros == i64::MIN) {
                    return Ok(word);
                }
                let date = date_of(micros.div_euclid(DAY) + DAY_2000);
                Parts { date: Some(date), clock: Some(clock_of(micros.rem_euclid(DAY))), east: (is == What::Instant).then_some(0) }
            }
            What::Zoned | What::Span => return Err("Postgres has no such value".into()),
        };
        is.write(parts, digits).ok_or_else(|| "the value is of another type than when the query was typed".into())
    }

    /// The text of a value from Postgres's own, in the styles it writes JSON in.
    fn read_text(is: What, digits: u8, text: &str) -> Option<String> {
        match is {
            What::Decimal => Some(text.to_owned()),
            What::Interval => interval(text).map(duration),
            _ if is_infinite(text) => Some(text.to_owned()),
            _ => is.write(iso(text)?, digits),
        }
    }

    fn past(text: &str) -> BoxError {
        format!("{text:?} is past what Postgres holds").into()
    }

    /// A finite interval's parts. The last numbers of each stand for its infinities from Postgres 17 on, and no
    /// driver says which version a value goes to.
    fn span_of(text: &str) -> Result<(i32, i32, i64), BoxError> {
        let parts = interval(text).ok_or_else(|| What::Interval.refuse(text))?;
        if is_infinite(&duration(parts)) { Err(past(text)) } else { Ok(parts) }
    }

    /// The binary form of a text.
    fn write(is: What, text: &str, out: &mut Vec<u8>) -> Result<(), BoxError> {
        let past = || past(text);
        // The last numbers of each type stand for its infinities.
        let held = |last: bool| if last && !is_infinite(text) { Err(past()) } else { Ok(()) };
        match is {
            What::Decimal => match special(text) {
                // Of no digits, by its sign alone.
                Some((_, sign)) => [0, 0, sign, 0].iter().for_each(|part: &u16| out.extend_from_slice(&part.to_be_bytes())),
                None => {
                    let (negative, digits, scale) = number(text).ok_or_else(|| is.refuse(text))?;
                    write_numeric(negative, &digits, scale, out)?;
                }
            },
            // In the binary form a parameter goes in, an older server reads the infinities as the finite interval of
            // those numbers.
            What::Interval if is_infinite(text) => {
                return Err(format!("Postgres 16 and older store an interval of {text} as a finite one: write '{text}'::interval in the statement").into());
            }
            What::Interval => {
                let (months, days, micros) = span_of(text)?;
                out.extend_from_slice(&micros.to_be_bytes());
                out.extend_from_slice(&days.to_be_bytes());
                out.extend_from_slice(&months.to_be_bytes());
            }
            What::Date if is_infinite(text) => out.extend_from_slice(&(if text.starts_with('-') { i32::MIN } else { i32::MAX }).to_be_bytes()),
            What::DateTime | What::Instant if is_infinite(text) => out.extend_from_slice(&(if text.starts_with('-') { i64::MIN } else { i64::MAX }).to_be_bytes()),
            _ => {
                let parts = is.parts(text, false)?;
                let day = parts.date.map(|date| days(date) - DAY_2000);
                match (day, parts.clock) {
                    (Some(day), None) => {
                        let day = i32::try_from(day).map_err(|_| past())?;
                        held(day == i32::MAX || day == i32::MIN)?;
                        out.extend_from_slice(&day.to_be_bytes());
                    }
                    (day, _) => {
                        let micros = day.unwrap_or(0).checked_mul(DAY).and_then(|day| day.checked_add(parts.micros())).ok_or_else(past)?;
                        held(micros == i64::MAX || micros == i64::MIN)?;
                        out.extend_from_slice(&micros.to_be_bytes());
                        if is == What::TimeTz {
                            out.extend_from_slice(&(-parts.east.unwrap_or(0)).to_be_bytes());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// A text as Postgres reads it in any session.
    fn sql(is: What, text: &str) -> Result<String, BoxError> {
        Ok(match is {
            What::Decimal if special(text).is_some() || number(text).is_some() => text.to_owned(),
            What::Decimal => return Err(is.refuse(text)),
            // A server with no infinite interval refuses the word.
            What::Date | What::DateTime | What::Instant | What::Interval if is_infinite(text) => text.to_owned(),
            What::Interval => interval_text(span_of(text)?),
            _ => is.parts(text, false)?.sql(),
        })
    }

    impl<K: Kind> PgBinary for InText<K> {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxError> {
            read(K::IS, K::DIGITS, bytes).map(InText::new)
        }
    }

    impl<K: Kind> PgWrite for InText<K> {
        fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxError> {
            write(K::IS, &self.0, out)
        }
    }

    /// The ids of a kind's type and of its array.
    #[cfg(feature = "_sqlx")]
    const fn ids(is: What) -> (u32, u32) {
        match is {
            What::Decimal => (1700, 1231),
            What::Date => (1082, 1182),
            What::Time => (1083, 1183),
            What::TimeTz => (1266, 1270),
            What::DateTime => (1114, 1115),
            What::Instant => (1184, 1185),
            What::Interval => (1186, 1187),
            What::Zoned | What::Span => (0, 0),
        }
    }

    on_sqlx!([K: Kind] InText<K>, ids(K::IS).0, ids(K::IS).1, |text| read_text(K::IS, K::DIGITS, text).map(InText::new).ok_or_else(|| K::IS.refuse(text)));

    impl<K: Kind> document::Text<document::Postgres> for InText<K> {
        type Value = String;
        fn read(text: &str) -> Option<String> {
            read_text(K::IS, K::DIGITS, text)
        }
    }

    impl<K: Kind> Wire<PgWire> for InText<K> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&sql(K::IS, &self.0).map_err(serde::ser::Error::custom)?)
        }
    }

    /// The text Postgres is sent for a member a row of the crate's own writes as `text`.
    pub fn pg_member<K: Kind>(text: &str, limit: Option<Limit>) -> Result<String, String> {
        member::<K>(text, limit, sql)
    }

    impl<K: Kind> PgRangeText for InText<K> {
        fn pg_range_text(&self) -> Result<String, BoxError> {
            sql(K::IS, &self.0)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn there_and_back<K: Kind>(text: &str) -> String {
            let mut bytes = Vec::new();
            InText::<K>::new(text).write_pg(PgType::OTHER, &mut bytes).unwrap_or_else(|e| panic!("{text}: {e}"));
            InText::<K>::decode_pg_binary(&bytes, 0).unwrap().0
        }

        #[test]
        fn a_numeric_keeps_its_digits() {
            for text in ["0", "0.00", "1.500", "-0.10", "12345678901234567890.123456789012345678901234567890", "0.00001", "10000", "100000000", "99990000.00010000", "NaN", "Infinity", "-Infinity"] {
                assert_eq!(there_and_back::<Decimal>(text), text);
            }
            for (text, written) in [("1e3", "1000"), ("+1.5E-3", "0.0015"), ("007", "7"), (".5", "0.5"), ("5.", "5"), ("-0", "0"), ("nan", "NaN")] {
                assert_eq!(there_and_back::<Decimal>(text), written);
            }
            for text in ["", ".", "-", "1e", "0x10", "1_000", " 1", "1,5", "12abc"] {
                assert!(InText::<Decimal>::new(text).write_pg(PgType::OTHER, &mut Vec::new()).is_err(), "{text}");
            }
        }

        #[test]
        fn a_date_or_a_time_is_iso_8601() {
            for text in ["2026-12-29", "-004712-01-01", "+5874897-12-31", "0000-01-01", "infinity", "-infinity"] {
                assert_eq!(there_and_back::<Date>(text), text);
            }
            for text in ["00:00:00", "24:00:00", "12:34:56.000001", "10:00:00.5"] {
                assert_eq!(there_and_back::<Time<AS_NEEDED>>(text), text);
            }
            assert_eq!((there_and_back::<TimeTz>("10:00:00.5-03:30:15"), there_and_back::<TimeTz>("10:00Z")), ("10:00:00.5-03:30:15".into(), "10:00:00+00".into()));
            for (text, written) in [("2026-12-29 10:11:12.5", "2026-12-29T10:11:12.500000"), ("1999-12-31T23:59:59.9999999", "1999-12-31T23:59:59.999999"), ("2026-12-29", "2026-12-29T00:00:00.000000"), ("infinity", "infinity")] {
                assert_eq!(there_and_back::<DateTime<6>>(text), written);
            }
            for (text, written) in [("2026-12-29T00:30:00+02:00", "2026-12-28T22:30:00.000000Z"), ("0044-03-15 12:00:00+00 BC", "-000043-03-15T12:00:00.000000Z")] {
                assert_eq!(there_and_back::<Instant<6>>(text), written);
            }
            for (text, written) in [("P1Y2M3DT4H5M6.789S", "P1Y2M3DT4H5M6.789S"), ("-P1DT2H", "-P1DT2H"), ("1 mon -1 days", "P1M-1D"), ("PT0.0000019S", "PT0.000001S")] {
                assert_eq!(there_and_back::<Interval>(text), written);
            }
        }

        #[test]
        fn a_text_of_another_kind_is_refused() {
            fn refused<K: Kind>(text: &str) -> String {
                InText::<K>::new(text).write_pg(PgType::OTHER, &mut Vec::new()).unwrap_err().to_string()
            }
            assert_eq!(refused::<DateTime<6>>("2026-12-29T10:11:12Z"), r#""2026-12-29T10:11:12Z" is no date and time with no offset, as 2026-12-29T10:11:12.5 is"#);
            assert!(refused::<Instant<6>>("2026-12-29T10:11:12").ends_with("is no date and time with its offset, as 2026-12-29T10:11:12.5Z is"));
            for text in ["2026-02-30", "2026-12-29T10:00:00", "tomorrow", "29/12/2026"] {
                refused::<Date>(text);
            }
            refused::<Time<AS_NEEDED>>("infinity");
            refused::<Interval>("2 fortnights");
            assert!(refused::<Interval>("-infinity").ends_with("write '-infinity'::interval in the statement"));
            // The last numbers of each type are its infinities', and not the time they count to.
            let past = [refused::<DateTime<6>>("+9999999-01-01"), refused::<DateTime<6>>("+294277-01-09T04:00:54.775807"), refused::<Date>("+5881610-07-11"), refused::<Interval>("P178956970Y7M2147483647DT2562047788H54.775807S")];
            assert!(past.iter().all(|why| why.ends_with("is past what Postgres holds")), "{past:?}");
        }

        #[test]
        fn a_member_is_written_as_any_session_reads_it() {
            let text = |is: What, text: &str| sql(is, text).unwrap();
            assert_eq!(text(What::Instant, "0000-01-01T00:30:00.1234567+01:00"), "0002-12-31 23:30:00.123456+00:00 BC");
            assert_eq!(text(What::DateTime, "+010000-01-01"), "10000-01-01 00:00:00");
            assert_eq!(text(What::Interval, "-P1DT2H"), "+0 mons -1 days -2:00:00.000000");
            assert_eq!((text(What::Decimal, "1.50"), text(What::Date, "infinity"), text(What::Interval, "-infinity")), ("1.50".into(), "infinity".into(), "-infinity".into()));
            assert!(sql(What::Decimal, "1; drop").is_err() && sql(What::Interval, "P178956970Y7M2147483647DT2562047788H54.775807S").is_err());
        }

        #[test]
        fn json_holds_the_columns_text() {
            fn inside<K: Kind>(text: &str) -> Option<String> {
                <InText<K> as document::Text<document::Postgres>>::read(text)
            }
            assert_eq!(inside::<Instant<6>>("2026-12-29T12:00:00.5+02:00").as_deref(), Some("2026-12-29T10:00:00.500000Z"));
            assert_eq!(inside::<DateTime<6>>("0044-03-15T00:00:00 BC").as_deref(), Some("-000043-03-15T00:00:00.000000"));
            assert_eq!((inside::<Interval>("1 day 02:00:00").as_deref(), inside::<Decimal>("1.50").as_deref()), (Some("P1DT2H"), Some("1.50")));
            assert_eq!((inside::<Date>("infinity").as_deref(), inside::<Date>("12/29/2026")), (Some("infinity"), None));
        }
    }
}

/// A MySQL `TIME`, which runs past a day either way: whether it is negative, and its hours, minutes, seconds and
/// nanoseconds.
#[cfg(feature = "mysql")]
fn span(text: &str) -> Option<(bool, u32, u8, u8, u32)> {
    let (negative, unsigned) = text.strip_prefix('-').map_or((false, text), |text| (true, text));
    let (hours, rest) = unsigned.split_once(':')?;
    let hours = (1..=3).contains(&hours.len()).then(|| crate::moment::number(hours, hours.len()))??;
    // The minutes and seconds of a time of day.
    let Parts { date: None, clock: Some((0, minute, second, nanos)), east: None } = iso(&format!("00:{rest}"))? else { return None };
    (minute < 60 && second < 60).then_some((negative, hours, minute, second, nanos))
}

#[cfg(feature = "mysql")]
#[doc(hidden)]
pub use mysql::{mysql_member, nullable};

#[cfg(feature = "mysql")]
mod mysql {
    use super::*;
    use crate::moment::fraction;
    use crate::__private::ArgumentBuffer;
    use crate::document;
    use crate::sqlx::encode::IsNull;
    use crate::sqlx::mysql::types::{MySqlTime, MySqlTimeSign};
    use crate::sqlx::mysql::{MySql, MySqlRow, MySqlTypeInfo, MySqlValueRef};
    use crate::sqlx::{self, Decode, Encode, Row, Type, TypeInfo};
    use crate::structured::{MysqlWire, Wire};
    use serde::Serializer;

    fn shown((negative, hours, minute, second, nanos): (bool, u32, u8, u8, u32), digits: u8) -> String {
        format!("{}{hours:02}:{minute:02}:{second:02}{}", if negative { "-" } else { "" }, fraction(nanos, digits))
    }

    fn time(text: &str) -> Result<MySqlTime, BoxError> {
        let (negative, hours, minute, second, nanos) = span(text).ok_or_else(|| What::Span.refuse(text))?;
        let micros = nanos / 1000;
        // MySQL has no negative zero.
        let sign = if negative && (hours, minute, second, micros) != (0, 0, 0, 0) { MySqlTimeSign::Negative } else { MySqlTimeSign::Positive };
        Ok(MySqlTime::new(sign, hours, minute, second, micros)?)
    }

    /// A date's or a time's text as MySQL reads it, its fraction cut to the microsecond. An instant's zone is the
    /// session's, which sqlx sets to UTC, unless it is in JSON, where it is written.
    fn sql(is: What, text: &str, zoned: bool) -> Result<String, BoxError> {
        Ok(match is {
            What::Decimal => plain(text, 65)?,
            What::Span => time(text)?.to_string(),
            _ => {
                let parts = is.parts(text, true)?;
                if parts.date.is_some_and(|date| !(0..=9999).contains(&date.0)) {
                    return Err(format!("{text:?} is past MySQL's years, which are of four digits").into());
                }
                let parts = Parts { clock: parts.clock.map(|(hour, minute, second, nanos)| (hour, minute, second, nanos / 1000 * 1000)), east: parts.east.filter(|_| zoned), ..parts };
                parts.iso("+00:00", AS_NEEDED).replace('T', " ")
            }
        })
    }

    /// The text of a value the server sends: a decimal's digits, and a date or a time in the protocol's binary form,
    /// whose first byte is how many more it has, or in its text.
    fn read(is: What, digits: u8, bytes: &[u8]) -> Result<String, BoxError> {
        if is == What::Decimal {
            return Ok(std::str::from_utf8(bytes)?.to_owned());
        }
        let retyped = || BoxError::from("the value is of another type than when the query was typed");
        let parts = match bytes {
            // No byte where every part is zero.
            [] | [0] => Parts { date: Some((0, 0, 0)), clock: Some((0, 0, 0, 0)), east: None },
            [4 | 7 | 11, year, century, month, day, clock @ ..] => {
                let micros = clock.get(3..7).map_or(Ok(0), |micros| micros.try_into().map(u32::from_le_bytes))?;
                let (hour, minute, second) = (clock.first().copied().unwrap_or(0), clock.get(1).copied().unwrap_or(0), clock.get(2).copied().unwrap_or(0));
                Parts { date: Some((u16::from_le_bytes([*year, *century]).into(), *month, *day)), clock: Some((hour, minute, second, micros * 1000)), east: None }
            }
            text => iso(std::str::from_utf8(text)?).ok_or_else(retyped)?,
        };
        in_zone(is, parts, digits).ok_or_else(retyped)
    }

    /// The text of a value whose zone, which MySQL leaves out, is the session's.
    fn in_zone(is: What, parts: Parts, digits: u8) -> Option<String> {
        let clock = if is == What::Date { None } else { parts.clock.or(Some((0, 0, 0, 0))) };
        is.write(Parts { clock, east: (is == What::Instant).then_some(0), ..parts }, digits)
    }

    /// A column that may be null, whose zero date sqlx takes for a NULL too.
    pub fn nullable<'r, T: Decode<'r, MySql> + Type<MySql>>(row: &'r MySqlRow, index: usize) -> sqlx::Result<Option<T>> {
        let value = row.try_get::<Option<T>, _>(index)?;
        // A NULL alone has no bytes.
        if value.is_none() && <&[u8] as Decode<'r, MySql>>::decode(row.try_get_raw(index)?).is_ok() {
            return T::decode(row.try_get_raw(index)?).map(Some).map_err(|source| sqlx::Error::ColumnDecode { index: index.to_string(), source });
        }
        Ok(value)
    }

    impl<K: Kind> Type<MySql> for InText<K> {
        fn type_info() -> MySqlTypeInfo {
            if K::IS == What::Span { <MySqlTime as Type<MySql>>::type_info() } else { <str as Type<MySql>>::type_info() }
        }

        fn compatible(ty: &MySqlTypeInfo) -> bool {
            match K::IS {
                What::Decimal => ty.name() == "DECIMAL",
                What::Date => ty.name() == "DATE",
                What::DateTime | What::Instant => matches!(ty.name(), "DATETIME" | "TIMESTAMP"),
                What::Span => ty.name() == "TIME",
                _ => false,
            }
        }
    }

    impl<'r, K: Kind> Decode<'r, MySql> for InText<K> {
        fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxError> {
            if K::IS == What::Span {
                let time = <MySqlTime as Decode<'r, MySql>>::decode(value)?;
                // Not `time.is_negative()`, which sqlx answers the wrong way round before 0.9.1.
                return Ok(InText::new(shown((time.sign().is_negative(), time.hours(), time.minutes(), time.seconds(), time.microseconds() * 1000), K::DIGITS)));
            }
            read(K::IS, K::DIGITS, <&[u8] as Decode<'r, MySql>>::decode(value)?).map(InText::new)
        }
    }

    impl<'q, K: Kind> Encode<'q, MySql> for InText<K> {
        fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, MySql>) -> Result<IsNull, BoxError> {
            match K::IS {
                What::Span => <MySqlTime as Encode<'q, MySql>>::encode_by_ref(&time(&self.0)?, buf),
                is => <String as Encode<'q, MySql>>::encode(sql(is, &self.0, false)?, buf),
            }
        }
    }

    impl<K: Kind> document::Text<document::MySql> for InText<K> {
        type Value = String;
        fn read(text: &str) -> Option<String> {
            match K::IS {
                What::Decimal => Some(text.to_owned()),
                What::Span => span(text).map(|span| shown(span, K::DIGITS)),
                is => in_zone(is, iso(text)?, K::DIGITS),
            }
        }
    }

    /// The text MySQL is sent for a member a row of the crate's own writes as `text`.
    pub fn mysql_member<K: Kind>(text: &str, limit: Option<Limit>) -> Result<String, String> {
        member::<K>(text, limit, |is, text| sql(is, text, true))
    }

    impl<K: Kind> Wire<MysqlWire> for InText<K> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&sql(K::IS, &self.0, true).map_err(serde::ser::Error::custom)?)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_value_is_read_with_its_types_digits() {
            let stamp = [11, 0xea, 0x07, 12, 29, 10, 11, 12, 0x20, 0xa1, 0x07, 0];
            assert_eq!(read(What::DateTime, 3, &stamp).unwrap(), "2026-12-29T10:11:12.500");
            assert_eq!((read(What::DateTime, 0, &stamp[..8]).unwrap(), read(What::Instant, 6, &stamp).unwrap()), ("2026-12-29T10:11:12".into(), "2026-12-29T10:11:12.500000Z".into()));
            assert_eq!((read(What::DateTime, 0, &[4, 0xea, 0x07, 12, 29]).unwrap(), read(What::Date, 0, &[4, 0xea, 0x07, 12, 29]).unwrap()), ("2026-12-29T00:00:00".into(), "2026-12-29".into()));
            assert_eq!((read(What::Date, 0, &[0]).unwrap(), read(What::DateTime, 0, b"2026-12-29 10:11:12").unwrap()), ("0000-00-00".into(), "2026-12-29T10:11:12".into()));
            let time = <InText<Span<3>> as document::Text<document::MySql>>::read;
            assert_eq!((time("-30:59:59.250000").as_deref(), time("838:59:59").as_deref(), time("5")), (Some("-30:59:59.250"), Some("838:59:59.000"), None));
            let at = <InText<Instant<0>> as document::Text<document::MySql>>::read;
            assert_eq!(at("2026-12-29 10:11:12.000000").as_deref(), Some("2026-12-29T10:11:12Z"));
        }

        #[test]
        fn a_value_is_written_as_mysql_reads_it() {
            let text = |is: What, text: &str| sql(is, text, false).unwrap();
            assert_eq!(text(What::DateTime, "2026-12-29T10:11:12.9999999"), "2026-12-29 10:11:12.999999");
            assert_eq!((text(What::Instant, "2026-12-29T00:30:00+02:00"), sql(What::Instant, "2026-12-29T00:30:00Z", true).unwrap()), ("2026-12-28 22:30:00".into(), "2026-12-29 00:30:00+00:00".into()));
            assert_eq!((text(What::Date, "0000-00-00"), text(What::Decimal, "-1.50e2"), text(What::Decimal, "0.10")), ("0000-00-00".into(), "-150".into(), "0.1".into()));
            assert_eq!((text(What::Span, "-838:59:59"), text(What::Span, "10:11:12.0000019"), text(What::Span, "-00:00:00")), ("-838:59:59".into(), "10:11:12.000001".into(), "0:00:00".into()));
            for (is, refused) in [(What::Decimal, "NaN"), (What::Date, "+010000-01-01"), (What::Date, "2026-02-30"), (What::Span, "839:00:00"), (What::Span, "10:60:00"), (What::Span, "P1D"), (What::DateTime, "infinity"), (What::Instant, "2026-00-00T00:00:00+02:00")] {
                assert!(sql(is, refused, false).is_err(), "{refused}");
            }
            assert_eq!((text(What::Instant, "0000-00-00T00:00:00Z"), text(What::DateTime, "2026-10-00T00:00:00")), ("0000-00-00 00:00:00".into(), "2026-10-00 00:00:00".into()));
        }
    }
}

#[cfg(feature = "tiberius_0_13")]
impl<K: Kind> crate::document::Text<crate::document::SqlServer> for InText<K> {
    type Value = String;
    fn read(text: &str) -> Option<String> {
        if K::IS == What::Decimal { Some(text.to_owned()) } else { K::IS.write(iso(text)?, K::DIGITS) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finer_second_is_cut() {
        let cut = |text: &str, digits| InText::<Zoned<3>>::new(text).fit(Limit::Fraction(digits)).unwrap().0;
        assert_eq!((cut("2026-12-29T10:11:12.9999+02:00", 3), cut("2026-12-29T10:11:12.9999Z", 0)), ("2026-12-29T10:11:12.999+02:00".into(), "2026-12-29T10:11:12Z".into()));
        assert_eq!((cut("2026-12-29T10:11:12", 3), cut("2026-12-29T10:11:12.5", 3)), ("2026-12-29T10:11:12".into(), "2026-12-29T10:11:12.5".into()));
        assert_eq!((cut("2026-12-29T10:11.5Z", 0), cut("2026-12-29T10:11:12.5.5Z", 0)), ("2026-12-29T10:11.5Z".into(), "2026-12-29T10:11:12.5.5Z".into()));
        #[cfg(feature = "mysql")]
        assert_eq!((InText::<Span<0>>::new("-30:59:59.99").fit(Limit::Fraction(1)).unwrap().0, InText::<Span<0>>::new("10:11.5").fit(Limit::Fraction(0)).unwrap().0), ("-30:59:59.9".into(), "10:11.5".into()));
        #[cfg(feature = "postgres")]
        for (text, digits, cut) in [("PT1M-0.5S", 0, "PT59S"), ("-PT1.9999S", 2, "-PT1.99S"), ("infinity", 0, "infinity"), ("PT1.5H", 0, "PT1.5H")] {
            assert_eq!(InText::<Interval>::new(text).fit(Limit::Fraction(digits)).unwrap().0, cut);
        }
    }

    #[test]
    fn a_decimal_is_held_to_its_digits() {
        let fit = |text: &str| InText::<Decimal>::new(text).fit(Limit::Digits { precision: 4, scale: 2 });
        assert_eq!(fit("12.50").unwrap().0, "12.50");
        assert!(fit("12.505").unwrap_err().contains("would be rounded") && fit("123").is_err() && fit("x").is_err());
        assert_eq!((number("-1.50"), number("1e3"), number("1e99999999999")), (Some((true, "150".into(), 2)), Some((false, "1".into(), -3)), None));
    }
}
