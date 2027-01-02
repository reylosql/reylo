//! Queries on tiberius 0.13, for SQL Server. The driver sends each parameter as the type of its Rust value,
//! text as an `nvarchar(4000)`, and SQL Server compares a `varchar` column with one by converting every row. So
//! a query calls `sp_executesql` itself, which declares each parameter as the type the query's analysis read.
//!
//! A decimal, a text or a time that the declared type would round or cut is declared as one that holds it, so
//! that it's compared as the value it is. Where the result takes the parameter's own type, or its cast names
//! one, the type stays: a finer time is cut to it, and a decimal, a text or bytes it can't hold are refused.

#[cfg(any(feature = "chrono", feature = "_time"))]
use crate::moment::Moment;
use crate::moment::Parts;
use crate::structured::JsonText;
use crate::{BoxError, UnexpectedRow};
use futures_core::stream::BoxStream;
use futures_util::io::{AsyncRead, AsyncWrite};
use futures_util::TryStreamExt;
use serde::Serialize;
use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use tiberius::time::{Date, DateTime2, DateTimeOffset, Time};
use tiberius::{Client, ColumnData, ColumnType, Command, CommandItem, CommandStream, Row};

/// Why a query on tiberius failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The driver's own error: the server's, or the connection's.
    SqlServer(tiberius::error::Error),
    /// The statement returned no row, where it returns one.
    RowNotFound,
    /// The statement returned a second row, where Reylo inferred at most one.
    UnexpectedRow(UnexpectedRow),
    /// The statement returned a second result set, where its row is typed from the first: a trigger's rows, for
    /// one, come before those of the query that set it off.
    UnexpectedResult,
    /// A parameter SQL Server has no such value of, refused before the statement is sent.
    #[non_exhaustive]
    Parameter { name: String, source: BoxError },
    /// A column that can't be read: its value has no Rust value of the field's type, or this database's
    /// column isn't the one the query was typed with.
    #[non_exhaustive]
    Column { name: String, source: BoxError },
    /// A query that can't run as it was built, as a count of a page.
    Query(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
type Read<T> = std::result::Result<T, BoxError>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SqlServer(e) => e.fmt(f),
            Error::RowNotFound => f.write_str("the statement returned no row, where it returns one"),
            Error::UnexpectedRow(e) => e.fmt(f),
            Error::UnexpectedResult => f.write_str("the statement returned more than one result set, as where a trigger returns rows of its own: Reylo types the first alone, so return the others from statements of their own"),
            Error::Parameter { name, source } => write!(f, "the parameter {name}: {source}"),
            Error::Column { name, source } => write!(f, "column {name}: {source}"),
            Error::Query(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SqlServer(e) => Some(e),
            Error::RowNotFound | Error::UnexpectedResult | Error::Query(_) => None,
            Error::UnexpectedRow(e) => Some(e),
            Error::Parameter { source, .. } | Error::Column { source, .. } => Some(&**source),
        }
    }
}

impl From<tiberius::error::Error> for Error {
    fn from(e: tiberius::error::Error) -> Self {
        Error::SqlServer(e)
    }
}

fn column(name: &str, source: impl Into<BoxError>) -> Error {
    Error::Column { name: name.into(), source: source.into() }
}

/// What a query runs on: a `tiberius::Client` over any stream. A transaction is the client itself, after a
/// `begin transaction` the app sends.
#[diagnostic::on_unimplemented(
    message = "a query on tiberius doesn't run on `{Self}`",
    note = "pass a `&mut tiberius::Client`; a pool's connection is dereferenced to one, as `&mut *connection` for bb8"
)]
pub trait Connection: Send {
    #[doc(hidden)]
    fn start<'c>(&'c mut self, command: Command<'_>) -> impl Future<Output = tiberius::Result<CommandStream<'c>>> + Send;
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Connection for Client<S> {
    async fn start<'c>(&'c mut self, command: Command<'_>) -> tiberius::Result<CommandStream<'c>> {
        command.exec(self).await
    }
}

// --- Parameters ---------------------------------------------------------------------------------------------

/// The type a parameter is declared as, and what of a value it holds.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Declared {
    /// By its name, which holds every value of its Rust type.
    As(&'static str),
    /// A `datetime2`, a `datetimeoffset` or a `time`, whose value is cut to `kept` digits of a second where the
    /// result takes the type. One of no digits is of seven.
    Clock { name: &'static str, kept: Option<u8> },
    /// A `date`, a `datetime` or a `smalldatetime`: cut to what it holds where the result takes the type, else
    /// declared as a `datetime2` where it doesn't hold the value.
    Moment { name: &'static str, kept: bool },
    /// A decimal of so many digits before its point and after it, by its type's name with them.
    Decimal { name: &'static str, whole: u32, scale: u32, kept: bool },
    /// A decimal that is a factor of a product, declared by its own digits: SQL Server describes one as a
    /// `numeric(38, 19)`, whose products keep as few as 6 digits after the point.
    Number,
    /// Bytes of at most so many, 0 for no bound: any past it are refused where `kept`.
    Bytes { most: u32, kept: bool },
    /// Text of at most so many UTF-16 units.
    Wide { most: u32, kept: bool },
    /// Text of at most so many bytes in `page`, the database's code page.
    Narrow { most: u32, kept: bool, page: &'static str },
}

/// A value on its way to the server.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub enum Value<'a> {
    Null,
    Bit(bool),
    Tiny(u8),
    Small(i16),
    Int(i32),
    Big(i64),
    Real(f32),
    Float(f64),
    Text(Cow<'a, str>),
    Bytes(Cow<'a, [u8]>),
    #[cfg(feature = "uuid")]
    Uuid(::uuid::Uuid),
    /// A decimal's digits.
    Decimal(String),
    /// A date, a time of day, or both: wall-clock ones, or with the offset they were written in.
    Time(Parts),
}

/// What writes a field's value.
#[doc(hidden)]
pub trait TdsWrite {
    fn value(&self) -> Read<Value<'_>>;
}

impl<T: TdsWrite + ?Sized> TdsWrite for &T {
    fn value(&self) -> Read<Value<'_>> {
        T::value(self)
    }
}

impl<T: TdsWrite> TdsWrite for Option<T> {
    fn value(&self) -> Read<Value<'_>> {
        self.as_ref().map_or(Ok(Value::Null), T::value)
    }
}

macro_rules! written {
    ($($(#[$on:meta])* $ty:ty => |$v:ident| $value:expr),* $(,)?) => {$(
        $(#[$on])*
        impl TdsWrite for $ty {
            fn value(&self) -> Read<Value<'_>> {
                let $v = self;
                Ok($value)
            }
        }
    )*};
}
written! {
    bool => |v| Value::Bit(*v),
    u8 => |v| Value::Tiny(*v),
    i16 => |v| Value::Small(*v),
    i32 => |v| Value::Int(*v),
    i64 => |v| Value::Big(*v),
    f32 => |v| finite(v.is_finite(), v).map(|()| Value::Real(*v))?,
    f64 => |v| finite(v.is_finite(), v).map(|()| Value::Float(*v))?,
    str => |v| Value::Text(v.into()),
    String => |v| Value::Text(v.as_str().into()),
    [u8] => |v| Value::Bytes(v.into()),
    Vec<u8> => |v| Value::Bytes(v.as_slice().into()),
    #[cfg(feature = "uuid")] ::uuid::Uuid => |v| Value::Uuid(*v),
    #[cfg(feature = "rust_decimal")] ::rust_decimal::Decimal => |v| Value::Decimal(v.to_string()),
    #[cfg(feature = "bigdecimal")] ::bigdecimal::BigDecimal => |v| Value::Decimal(crate::exact::plain(v, 38).ok_or("SQL Server's decimals hold 38 digits, and this one has more")?),
    JsonText => |v| Value::Text(v.0.as_ref().map_err(|why| why.clone())?.as_str().into()),
}

fn finite(is: bool, value: &dyn fmt::Display) -> Read<()> {
    if is { Ok(()) } else { Err(format!("SQL Server has no float for {value}").into()) }
}

/// Any value serde writes, as its JSON.
#[doc(hidden)]
pub struct TdsJson<T>(pub T);

impl<T: Serialize> TdsWrite for TdsJson<T> {
    fn value(&self) -> Read<Value<'_>> {
        Ok(Value::Text(serde_json::to_string(&self.0)?.into()))
    }
}

/// One of an enum's values, as its label.
#[doc(hidden)]
pub struct TdsLabel<T>(pub T);

impl<T: crate::Enum> TdsWrite for TdsLabel<T> {
    fn value(&self) -> Read<Value<'_>> {
        Ok(Value::Text(self.0.label().into()))
    }
}

/// Days from 0001-01-01 to a date, as SQL Server counts them, of a year it has.
fn day((year, month, day): (i32, u8, u8)) -> Read<i64> {
    if !(1..=9999).contains(&year) {
        return Err(format!("the year {year} isn't from 1 to 9999, as SQL Server's are").into());
    }
    let (y, m) = (i64::from(year) - i64::from(month < 3), i64::from(month));
    let of_year = (153 * ((m + 9) % 12) + 2) / 5 + i64::from(day) - 1;
    Ok(y * 365 + y / 4 - y / 100 + y / 400 + of_year - 306)
}

/// The date `days` from 0001-01-01.
fn date_of(days: i64) -> (i32, u8, u8) {
    let days = days + 306;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    ((year + era * 400 + i64::from(month < 3)) as i32, month as u8, (of_year - (153 * shifted + 2) / 5 + 1) as u8)
}

/// How many of `time`'s ticks a second has: tenths of a microsecond, the finest SQL Server keeps.
const SECOND: u64 = 10_000_000;
const DAY: i64 = 86_400 * SECOND as i64;
/// 1900-01-01, from which a `datetime` counts its days.
#[cfg(any(feature = "chrono", feature = "_time", feature = "migrate"))]
const DAY_1900: i64 = 693_595;

fn ticks((hour, minute, second, nanos): (u8, u8, u8, u32)) -> u64 {
    (u64::from(hour) * 3600 + u64::from(minute) * 60 + u64::from(second)) * SECOND + u64::from(nanos / 100)
}

fn clock_of(ticks: u64) -> (u8, u8, u8, u32) {
    let seconds = ticks / SECOND;
    ((seconds / 3600) as u8, (seconds / 60 % 60) as u8, (seconds % 60) as u8, (ticks % SECOND) as u32 * 100)
}

/// A parameter as `sp_executesql` takes it: the type it is declared as, and its value.
type Sending<'a> = (Cow<'static, str>, ColumnData<'a>);

/// A value of `length`, declared as the type `name` of `most`, or as its `max` for one past that, which a type
/// that's `kept` refuses: the server would cut it.
fn sized<'a>(name: &str, most: u32, kept: bool, length: usize, value: ColumnData<'a>) -> Read<Sending<'a>> {
    if kept && most > 0 && length > most as usize {
        return Err(format!("its cast to {name}({most}) would cut it").into());
    }
    // An empty one has no bound either: what it is joined to isn't cut at 8000 bytes then.
    let bounded = most > 0 && length > 0 && length <= most as usize;
    Ok((if bounded { format!("{name}({most})") } else { format!("{name}(max)") }.into(), value))
}

/// How many bytes `text` takes in the code page `page`. The server writes a character the page lacks as a `?`, or
/// as one that looks like it, and reports nothing.
fn in_page(page: &str, text: &str) -> Read<usize> {
    if text.is_ascii() {
        return Ok(text.len());
    }
    let encoding = encoding_rs::Encoding::for_label(page.as_bytes());
    if let Some(bytes) = encoding.and_then(|encoding| encoded(encoding, text)) {
        return Ok(bytes);
    }
    let lacks = |c: &char| !c.is_ascii() && encoding.is_none_or(|encoding| encoded(encoding, c.encode_utf8(&mut [0; 4])).is_none());
    let c = text.chars().find(lacks).unwrap_or(char::REPLACEMENT_CHARACTER);
    let not = if encoding.is_some() { "doesn't have" } else { "may not have" };
    Err(format!("it has the character {c} (U+{:04X}), which the database's code page {not}: cast it to nvarchar in the statement", u32::from(c)).into())
}

/// How many bytes `text` takes in `encoding`, or none where SQL Server's table of it lacks a character. The standard's
/// tables write a few as others (`¥` as Shift JIS's backslash), and have more in GBK and Big5, where the server's keep
/// those places for private use.
fn encoded(encoding: &'static encoding_rs::Encoding, text: &str) -> Option<usize> {
    let (bytes, _, lacks) = encoding.encode(text);
    if lacks || encoding.decode_without_bom_handling(&bytes).0 != text {
        return None;
    }
    let private: fn(u16) -> bool = match encoding.name() {
        "GBK" => |pair| matches!(pair, 0xA6D9..=0xA6DF | 0xA6EC | 0xA6ED | 0xA6F3 | 0xA8BC | 0xA8BF | 0xA989..=0xA995 | 0xFE50..),
        "Big5" => |pair| matches!(pair, 0xA3C0..=0xA3E0 | 0xC6A1..=0xC8FE | 0xF9FE..),
        _ => return Some(bytes.len()),
    };
    let mut at = 0;
    while let Some(&lead) = bytes.get(at) {
        // Every pair's first byte is past ASCII, and so is GBK's euro, a byte alone.
        let pair = bytes.get(at + 1).filter(|_| lead > 0x80).map(|&trail| u16::from_be_bytes([lead, trail]));
        if pair.is_some_and(private) {
            return None;
        }
        at += if pair.is_some() { 2 } else { 1 };
    }
    Some(bytes.len())
}

fn narrow<'a>(most: u32, kept: bool, page: &str, text: Cow<'a, str>) -> Read<Sending<'a>> {
    let length = in_page(page, &text)?;
    // What a varchar(8000) is added to is cut at 8000 bytes without an error, and a varchar(max)'s isn't.
    let most = if length > 4000 && !kept { 0 } else { most };
    sized("varchar", most, kept, length, ColumnData::String(Some(text)))
}

/// How many digits a decimal has before its point, and after it.
fn digits_of_text(digits: &str) -> (u32, u32) {
    let unsigned = digits.trim_start_matches(['+', '-']);
    let (before, after) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    (before.trim_start_matches('0').len() as u32, after.trim_end_matches('0').len() as u32)
}

/// A decimal as the type the statement gives it, or as one that holds it, with a digit to spare that `round()`
/// may carry into.
fn decimal<'a>(name: &'static str, whole: u32, scale: u32, digits: String) -> Sending<'a> {
    let (before, after) = digits_of_text(&digits);
    let ty = if before > whole || after > scale {
        let scale = after.max(scale.min(37_u32.saturating_sub(before)));
        format!("decimal({}, {scale})", (before.max(whole) + 1 + scale).min(38)).into()
    } else {
        name.into()
    };
    (ty, ColumnData::String(Some(digits.into())))
}

/// A factor of a product. SQL Server gives a result as many digits as its operands' types leave of 38, so that with
/// one of 16 a product of an amount and a count is exact, and so is one with a rate that is a quotient itself.
fn number<'a>(digits: String) -> Sending<'a> {
    let (before, after) = digits_of_text(&digits);
    let precision = (before + after + 1).clamp(16, 38);
    let scale = after.max(precision.saturating_sub(before + 1));
    (format!("decimal({precision}, {scale})").into(), ColumnData::String(Some(digits.into())))
}

/// `nanos` cut to `digits` digits of a second.
fn cut(nanos: u32, digits: u8) -> u32 {
    nanos - nanos % 10u32.pow(9 - u32::from(digits.min(9)))
}

/// A fraction of a second cut to the last of `datetime`'s ticks, which are 1/300 of one, by the milliseconds it
/// writes them as: .000, .003 and .007.
fn legacy(nanos: u32) -> u32 {
    let past = nanos % 10_000_000;
    // .0066667, the third tick as a finer type writes it, is the third too.
    let tick = if past >= 6_666_700 { 7_000_000 } else if past >= 3_000_000 { 3_000_000 } else { 0 };
    nanos - past + tick
}

fn stamp(date: (i32, u8, u8), clock: (u8, u8, u8, u32)) -> Read<DateTime2> {
    Ok(DateTime2::new(Date::new(day(date)? as u32), Time::new(ticks(clock), 7)))
}

/// A date, a time or both, declared as `name`.
fn time(name: &'static str, parts: Parts) -> Read<Sending<'static>> {
    Ok((name.into(), match parts {
        Parts { date: Some(date), clock: None, .. } => ColumnData::Date(Some(Date::new(day(date)? as u32))),
        Parts { date: None, clock: Some(clock), .. } => ColumnData::Time(Some(Time::new(ticks(clock), 7))),
        Parts { date: Some(date), clock: Some(clock), east: None } => ColumnData::DateTime2(Some(stamp(date, clock)?)),
        // The server keeps the instant in UTC, and the offset beside it.
        Parts { date: Some(date), clock: Some(clock), east: Some(east) } => {
            if east % 60 != 0 || east.abs() > 14 * 3600 {
                return Err("SQL Server's offsets are whole minutes, up to 14:00 either way".into());
            }
            let utc = day(date)? * DAY + ticks(clock) as i64 - i64::from(east) * SECOND as i64;
            let date = date_of(utc.div_euclid(DAY));
            ColumnData::DateTimeOffset(Some(DateTimeOffset::new(stamp(date, clock_of(utc.rem_euclid(DAY) as u64))?, (east / 60) as i16)))
        }
        Parts { date: None, clock: None, .. } => ColumnData::String(None),
    }))
}

impl Declared {
    /// The type `value` is declared as, and what is sent of it; or why the type doesn't hold it.
    fn hold<'a>(self, value: Value<'a>) -> Read<Sending<'a>> {
        Ok(match (self, value) {
            (_, Value::Null) => self.null()?,
            (Declared::Bytes { most, kept }, Value::Bytes(bytes)) => sized("varbinary", most, kept, bytes.len(), ColumnData::Binary(Some(bytes)))?,
            (Declared::Wide { most, kept }, Value::Text(text)) => sized("nvarchar", most, kept, text.encode_utf16().count(), ColumnData::String(Some(text)))?,
            (Declared::Narrow { most, kept, page }, Value::Text(text)) => narrow(most, kept, page, text)?,
            (Declared::Decimal { name, whole, scale, kept: false }, Value::Decimal(digits)) => decimal(name, whole, scale, digits),
            (Declared::Decimal { name, whole, scale, kept: true }, Value::Decimal(digits)) => {
                crate::fit::digits(&digits, whole + scale, scale as i32).map_err(|why| format!("it {why}"))?;
                (name.into(), ColumnData::String(Some(digits.into())))
            }
            (Declared::Number, Value::Decimal(digits)) => number(digits),
            (Declared::Clock { name, kept }, Value::Time(mut parts)) => {
                parts.clock = parts.clock.map(|(h, m, s, nanos)| (h, m, s, cut(nanos, kept.unwrap_or(7))));
                time(name, parts)?
            }
            (Declared::Moment { name, kept }, Value::Time(parts)) => {
                let held = Parts { clock: parts.clock.map(|(hour, minute, second, nanos)| if name == "smalldatetime" { (hour, minute, 0, 0) } else { (hour, minute, second, legacy(nanos)) }), ..parts };
                let first = if name == "smalldatetime" { 1900 } else { 1753 };
                let last = if name == "smalldatetime" { (2079, 6, 6) } else { (9999, 12, 31) };
                let ranged = name == "date" || parts.date.is_some_and(|date| date.0 >= first && date <= last);
                if kept && ranged { time(name, held)? } else { time(if held == parts && ranged { name } else { "datetime2" }, parts)? }
            }
            (Declared::As(name), value) => (name.into(), match value {
                Value::Bit(v) => ColumnData::Bit(Some(v)),
                Value::Tiny(v) => ColumnData::U8(Some(v)),
                Value::Small(v) => ColumnData::I16(Some(v)),
                Value::Int(v) => ColumnData::I32(Some(v)),
                Value::Big(v) => ColumnData::I64(Some(v)),
                Value::Real(v) => ColumnData::F32(Some(v)),
                Value::Float(v) => ColumnData::F64(Some(v)),
                Value::Text(v) => ColumnData::String(Some(v)),
                #[cfg(feature = "uuid")]
                Value::Uuid(v) => ColumnData::Guid(Some(v)),
                other => return Err(format!("{other:?} is no {name}").into()),
            }),
            (declared, value) => return Err(format!("{value:?} is no value of {declared:?}").into()),
        })
    }

    /// NULL, of a type SQL Server converts into this one.
    fn null(self) -> Read<Sending<'static>> {
        match self {
            Declared::As(name) | Declared::Clock { name, .. } | Declared::Moment { name, .. } | Declared::Decimal { name, .. } => Ok((name.into(), ColumnData::String(None))),
            Declared::Number => Ok(("decimal(38, 19)".into(), ColumnData::String(None))),
            Declared::Bytes { most, .. } => sized("varbinary", most, false, 1, ColumnData::Binary(None)),
            Declared::Wide { most, .. } => sized("nvarchar", most, false, 1, ColumnData::String(None)),
            Declared::Narrow { most, .. } => sized("varchar", most, false, 1, ColumnData::String(None)),
        }
    }
}

/// A parameter: the type the statement gives it, and its value.
#[doc(hidden)]
pub struct Arg<'a> {
    name: &'static str,
    declared: Declared,
    value: &'a (dyn TdsWrite + Sync),
}

impl<'a> Arg<'a> {
    pub fn new(name: &'static str, declared: Declared, value: &'a (dyn TdsWrite + Sync)) -> Self {
        Arg { name, declared, value }
    }

    fn hold(&self) -> Result<Sending<'a>> {
        self.value.value().and_then(|value| self.declared.hold(value)).map_err(|source| Error::Parameter { name: self.name.into(), source })
    }

    /// The parameter with a copy of its value.
    pub fn owned(self) -> Bound {
        Bound(self.hold().map(|(ty, value)| (ty, owned(value))))
    }
}

/// A parameter that borrows nothing.
#[doc(hidden)]
pub struct Bound(Result<Sending<'static>>);

/// A statement as it is sent.
#[doc(hidden)]
pub struct Sent<'a> {
    pub sql: &'static str,
    /// In the order the statement numbers its parameters, `@p_1` first.
    pub args: Vec<Arg<'a>>,
}

/// `data` with nothing borrowed.
fn owned(data: ColumnData<'_>) -> ColumnData<'static> {
    match data {
        ColumnData::String(v) => ColumnData::String(v.map(|v| v.into_owned().into())),
        ColumnData::Binary(v) => ColumnData::Binary(v.map(|v| v.into_owned().into())),
        ColumnData::Xml(v) => ColumnData::Xml(v.map(|v| Cow::Owned(v.into_owned()))),
        ColumnData::U8(v) => ColumnData::U8(v),
        ColumnData::I16(v) => ColumnData::I16(v),
        ColumnData::I32(v) => ColumnData::I32(v),
        ColumnData::I64(v) => ColumnData::I64(v),
        ColumnData::F32(v) => ColumnData::F32(v),
        ColumnData::F64(v) => ColumnData::F64(v),
        ColumnData::Bit(v) => ColumnData::Bit(v),
        ColumnData::Guid(v) => ColumnData::Guid(v),
        ColumnData::Numeric(v) => ColumnData::Numeric(v),
        ColumnData::DateTime(v) => ColumnData::DateTime(v),
        ColumnData::SmallDateTime(v) => ColumnData::SmallDateTime(v),
        ColumnData::Time(v) => ColumnData::Time(v),
        ColumnData::Date(v) => ColumnData::Date(v),
        ColumnData::DateTime2(v) => ColumnData::DateTime2(v),
        ColumnData::DateTimeOffset(v) => ColumnData::DateTimeOffset(v),
    }
}

impl<'a> Sent<'a> {
    /// The call that runs the statement, which holds its own copy of each value.
    pub fn owned(self) -> Result<Command<'static>> {
        call(self.sql.into(), self.args.into_iter().map(|arg| arg.owned().0))
    }

    fn command(&self) -> Result<Command<'a>> {
        call(self.sql.into(), self.args.iter().map(Arg::hold))
    }
}

/// The call that runs `sql` with `values`.
fn call<'v>(sql: Cow<'v, str>, values: impl Iterator<Item = Result<Sending<'v>>>) -> Result<Command<'v>> {
    let mut types = Vec::new();
    let mut held = Vec::new();
    for (i, value) in values.enumerate() {
        let (ty, value) = value?;
        let name = format!("@p_{}", i + 1);
        types.push(format!("{name} {ty}"));
        held.push((name, value));
    }
    let mut command = Command::new("sp_executesql");
    command.bind_param("@stmt", sql);
    if !held.is_empty() {
        command.bind_param("@params", Cow::<str>::Owned(types.join(", ")));
    }
    for (name, value) in held {
        command.bind_param(name, value);
    }
    Ok(command)
}

/// The call that runs the statement `sql`, whose text is a run's own.
pub(crate) fn command(sql: String, values: Vec<Bound>) -> Result<Command<'static>> {
    call(sql.into(), values.into_iter().map(|value| value.0))
}

// --- Rows ---------------------------------------------------------------------------------------------------

/// What reads a column's value.
#[doc(hidden)]
pub trait TdsRead: Sized {
    /// The value, none for NULL.
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>>;
}

/// The error of a column whose type is another's than when the query was typed.
fn retyped<T>(ty: ColumnType) -> Read<T> {
    Err(format!("its type on this database is {ty:?}, and was another when the query was typed: build again on this database's schema").into())
}

macro_rules! read {
    ($($(#[$on:meta])* $ty:ty => $($variant:ident)|+),* $(,)?) => {$(
        $(#[$on])*
        impl TdsRead for $ty {
            fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
                match data {
                    $(ColumnData::$variant(value))|+ => Ok(*value),
                    _ => retyped(ty),
                }
            }
        }
    )*};
}
read! {
    bool => Bit,
    u8 => U8,
    i16 => I16,
    i32 => I32,
    i64 => I64,
    f32 => F32,
    #[cfg(feature = "uuid")] ::uuid::Uuid => Guid,
}

impl TdsRead for f64 {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        match data {
            // The driver gives money as a float.
            ColumnData::F64(value) if !matches!(ty, ColumnType::Money | ColumnType::Money4) => Ok(*value),
            _ => retyped(ty),
        }
    }
}

impl TdsRead for String {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        match data {
            ColumnData::String(value) => Ok(value.as_ref().map(|text| text.clone().into_owned())),
            ColumnData::Xml(value) => Ok(value.as_ref().map(|xml| xml.clone().into_owned().into_string())),
            _ => retyped(ty),
        }
    }
}

impl TdsRead for Vec<u8> {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        match data {
            ColumnData::Binary(value) if ty != ColumnType::Udt => Ok(value.as_ref().map(|bytes| bytes.clone().into_owned())),
            _ => retyped(ty),
        }
    }
}

impl<R: crate::document::Read<crate::document::SqlServer>> TdsRead for crate::document::Document<crate::document::SqlServer, R> {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        match data {
            ColumnData::String(value) => value.as_deref().map(Self::parse).transpose(),
            _ => retyped(ty),
        }
    }
}

impl<T: serde::de::DeserializeOwned> TdsRead for TdsJson<T> {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        match data {
            ColumnData::String(value) => Ok(value.as_deref().map(serde_json::from_str).transpose()?.map(TdsJson)),
            _ => retyped(ty),
        }
    }
}

impl<T: crate::Enum> TdsRead for TdsLabel<T> {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        let Some(label) = String::read(ty, data)? else { return Ok(None) };
        let value = T::from_label(&label).ok_or_else(|| format!("{label:?} is no value of the enum Reylo inferred for the column ({})", T::LABELS.join(", ")))?;
        Ok(Some(TdsLabel(value)))
    }
}

/// `value` with its last `scale` digits after the point.
#[cfg(any(feature = "rust_decimal", feature = "bigdecimal", feature = "migrate"))]
fn digits_of(value: i128, scale: u32) -> String {
    let (sign, digits) = (if value < 0 { "-" } else { "" }, format!("{:0>1$}", value.unsigned_abs(), scale as usize + 1));
    let (whole, fraction) = digits.split_at(digits.len() - scale as usize);
    if scale == 0 { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") }
}

/// A `decimal`'s digits, or a `money`'s, which the driver gives as a float: exact below 2^39, where no two
/// amounts are one float.
#[cfg(any(feature = "rust_decimal", feature = "bigdecimal"))]
fn exact(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<String>> {
    match (ty, data) {
        (_, ColumnData::Numeric(value)) => Ok(value.map(|n| digits_of(n.value(), u32::from(n.scale())))),
        (ColumnType::Money | ColumnType::Money4, ColumnData::F64(value)) => value.map(|amount| {
            if amount.abs() < (1u64 << 39) as f64 {
                // Not through a product by 10,000, which is rounded once more.
                Ok(format!("{amount:.4}"))
            } else {
                Err("tiberius gives an amount of money past 549,755,813,887 as the nearest float: select it as a decimal (`cast(x as decimal(19, 4))`) to keep it".into())
            }
        }).transpose(),
        _ => retyped(ty),
    }
}

#[cfg(feature = "rust_decimal")]
impl TdsRead for ::rust_decimal::Decimal {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        let Some(digits) = exact(ty, data)? else { return Ok(None) };
        // Its zeros past the 28th digit are ones a Decimal has no room for, and loses no value without.
        let shorter = || digits.contains('.').then(|| digits.trim_end_matches('0').trim_end_matches('.'));
        let read = Self::from_str_exact(&digits).ok().or_else(|| Self::from_str_exact(shorter()?).ok());
        read.map(Some).ok_or_else(|| "the value is out of rust_decimal's range: read the column as text (`convert(varchar(40), x)`) to keep it".into())
    }
}

#[cfg(feature = "bigdecimal")]
impl TdsRead for ::bigdecimal::BigDecimal {
    fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
        Ok(exact(ty, data)?.map(|digits| digits.parse::<Self>().map_err(|e| e.to_string())).transpose()?)
    }
}

/// `time` in tenths of a microsecond.
#[cfg(any(feature = "chrono", feature = "_time", feature = "migrate"))]
fn seven(time: Time) -> u64 {
    time.increments() * 10u64.pow(7 - u32::from(time.scale().min(7)))
}

/// A date's, a time's or both, as its parts.
#[cfg(any(feature = "chrono", feature = "_time", feature = "migrate"))]
fn parts(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Parts>> {
    let date = |days: i64| Some(date_of(days));
    let of = |stamp: DateTime2| (i64::from(stamp.date().days()), seven(stamp.time()));
    Ok(match data {
        ColumnData::Date(value) => value.map(|v| Parts { date: date(i64::from(v.days())), ..Parts::default() }),
        ColumnData::Time(value) => value.map(|v| Parts { clock: Some(clock_of(seven(v))), ..Parts::default() }),
        ColumnData::DateTime2(value) => value.map(of).map(|(days, clock)| Parts { date: date(days), clock: Some(clock_of(clock)), east: None }),
        ColumnData::DateTimeOffset(value) => value.map(|v| {
            // Kept in UTC, with the offset it is shown in.
            let ((days, clock), east) = (of(v.datetime2()), i32::from(v.offset()) * 60);
            let local = days * DAY + clock as i64 + i64::from(east) * SECOND as i64;
            Parts { date: date(local.div_euclid(DAY)), clock: Some(clock_of(local.rem_euclid(DAY) as u64)), east: Some(east) }
        }),
        ColumnData::DateTime(value) => value.map(|v| {
            // Its ticks of 1/300 of a second, as the milliseconds the server writes them as.
            let millis = (u64::from(v.seconds_fragments()) * 10 + 1) / 3;
            Parts { date: date(DAY_1900 + i64::from(v.days())), clock: Some(clock_of(millis * (SECOND / 1000))), east: None }
        }),
        ColumnData::SmallDateTime(value) => value.map(|v| Parts { date: date(DAY_1900 + i64::from(v.days())), clock: Some(clock_of(u64::from(v.seconds_fragments()) * 60 * SECOND)), east: None }),
        _ => return retyped(ty),
    })
}

#[cfg(any(feature = "chrono", feature = "_time"))]
fn moment<T: Moment>(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<T>> {
    let Some(parts) = parts(ty, data)? else { return Ok(None) };
    // Whether it takes a value with these parts at all.
    let any = Parts { date: parts.date.map(|_| (2000, 1, 1)), clock: parts.clock.map(|_| (0, 0, 0, 0)), east: parts.east.map(|_| 0) };
    match T::of(parts) {
        None if T::of(any).is_some() => Err("the value is out of its Rust type's range: read the column as text (`convert(varchar(40), x, 126)`) to keep it".into()),
        None => retyped(ty),
        read => Ok(read),
    }
}

/// A value as text, as the command line's own client writes one for a migration's run: a `bit` as `1` or `0`,
/// bytes in hexadecimal after `\x`, and a time as ISO 8601 writes it, with a space for its `T`.
#[cfg(feature = "migrate")]
pub(crate) fn text(ty: ColumnType, data: &ColumnData<'static>) -> Option<String> {
    let digits = match data {
        ColumnData::DateTime(_) => 3,
        ColumnData::Time(v) => (*v)?.scale(),
        ColumnData::DateTime2(v) => (*v)?.time().scale(),
        ColumnData::DateTimeOffset(v) => (*v)?.datetime2().time().scale(),
        _ => 0,
    };
    if let Ok(parts) = parts(ty, data) {
        let Parts { date, clock, east } = parts?;
        let date = date.map(|(year, month, day)| format!("{year:04}-{month:02}-{day:02}"));
        let clock = clock.map(|(hour, minute, second, nanos)| {
            let fraction = format!(".{:07}", nanos / 100);
            format!("{hour:02}:{minute:02}:{second:02}{}", if digits == 0 { "" } else { &fraction[..=usize::from(digits.min(7))] })
        });
        let east = east.map(|east| format!("{}{:02}:{:02}", if east < 0 { '-' } else { '+' }, east.abs() / 3600, east.abs() / 60 % 60));
        return Some([date, clock, east].into_iter().flatten().collect::<Vec<_>>().join(" "));
    }
    match data {
        ColumnData::Bit(v) => v.map(|v| if v { "1".into() } else { "0".into() }),
        ColumnData::U8(v) => v.map(|v| v.to_string()),
        ColumnData::I16(v) => v.map(|v| v.to_string()),
        ColumnData::I32(v) => v.map(|v| v.to_string()),
        ColumnData::I64(v) => v.map(|v| v.to_string()),
        ColumnData::F32(v) => v.map(|v| v.to_string()),
        ColumnData::F64(v) => v.map(|v| v.to_string()),
        ColumnData::Numeric(v) => v.map(|v| digits_of(v.value(), u32::from(v.scale()))),
        ColumnData::Guid(v) => v.map(|v| v.to_string()),
        ColumnData::Binary(v) => v.as_deref().map(reylo_migrate::db::binary_text),
        ColumnData::String(_) | ColumnData::Xml(_) => String::read(ty, data).ok().flatten(),
        _ => None,
    }
}

/// A `datetimeoffset`, with the offset it was written in.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct Zoned<T>(pub T);

#[cfg(any(feature = "chrono", feature = "_time"))]
macro_rules! times {
    ($($ty:ty => |$v:ident| $parts:expr),* $(,)?) => {$(
        impl TdsRead for $ty {
            fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
                moment(ty, data)
            }
        }
        impl TdsWrite for $ty {
            fn value(&self) -> Read<Value<'_>> {
                let $v = self;
                Ok(Value::Time($parts))
            }
        }
    )*};
}

#[cfg(feature = "chrono")]
mod with_chrono {
    use super::*;
    use ::chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

    fn date(v: &impl Datelike) -> Option<(i32, u8, u8)> {
        Some((v.year(), v.month() as u8, v.day() as u8))
    }

    /// chrono keeps a leap second as a fraction of a whole one or more, which SQL Server has none of.
    fn clock(v: &impl Timelike) -> Option<(u8, u8, u8, u32)> {
        Some((v.hour() as u8, v.minute() as u8, v.second() as u8, v.nanosecond().min(999_999_999)))
    }

    times! {
        NaiveDate => |v| Parts { date: date(v), ..Parts::default() },
        NaiveTime => |v| Parts { clock: clock(v), ..Parts::default() },
        NaiveDateTime => |v| Parts { date: date(v), clock: clock(v), east: None },
        Zoned<DateTime<FixedOffset>> => |v| Parts { date: date(&v.0), clock: clock(&v.0), east: Some(v.0.offset().local_minus_utc()) },
    }

    impl Moment for Zoned<DateTime<FixedOffset>> {
        fn of(parts: Parts) -> Option<Self> {
            let offset = FixedOffset::east_opt(parts.east?)?;
            NaiveDateTime::of(Parts { east: None, ..parts })?.and_local_timezone(offset).single().map(Zoned)
        }
    }
}

#[cfg(feature = "_time")]
mod with_time {
    use super::*;
    use ::time::{Date, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

    fn date(v: Date) -> Option<(i32, u8, u8)> {
        Some((v.year(), v.month() as u8, v.day()))
    }

    fn clock(v: Time) -> Option<(u8, u8, u8, u32)> {
        Some((v.hour(), v.minute(), v.second(), v.nanosecond()))
    }

    times! {
        Date => |v| Parts { date: date(*v), ..Parts::default() },
        Time => |v| Parts { clock: clock(*v), ..Parts::default() },
        PrimitiveDateTime => |v| Parts { date: date(v.date()), clock: clock(v.time()), east: None },
        Zoned<OffsetDateTime> => |v| Parts { date: date(v.0.date()), clock: clock(v.0.time()), east: Some(v.0.offset().whole_seconds()) },
    }

    impl Moment for Zoned<OffsetDateTime> {
        fn of(parts: Parts) -> Option<Self> {
            let offset = UtcOffset::from_whole_seconds(parts.east?).ok()?;
            Some(Zoned(PrimitiveDateTime::of(Parts { east: None, ..parts })?.assume_offset(offset)))
        }
    }
}

/// jiff's values, each as the `time` value of its meaning.
#[cfg(feature = "jiff")]
mod with_jiff {
    use super::*;
    use crate::jiff_codec::{Jiff, ViaTime};
    use ::jiff::tz::{Offset, TimeZone};

    impl<T: ViaTime<Time: TdsRead>> TdsRead for Jiff<T> {
        fn read(ty: ColumnType, data: &ColumnData<'static>) -> Read<Option<Self>> {
            <T::Time as TdsRead>::read(ty, data)?.map(|time| T::from_time(time).map(Jiff)).transpose()
        }
    }

    impl<T: ViaTime<Time: TdsWrite>> TdsWrite for Jiff<T> {
        fn value(&self) -> Read<Value<'_>> {
            match self.0.to_time()?.value()? {
                Value::Time(parts) => Ok(Value::Time(parts)),
                _ => unreachable!("each of jiff's values is a time"),
            }
        }
    }

    impl Moment for Zoned<::jiff::ZonedDateTime> {
        fn of(parts: Parts) -> Option<Self> {
            let offset = Offset::from_seconds(parts.east?).ok()?;
            let (year, month, day) = parts.date?;
            let (hour, minute, second, nanos) = parts.clock?;
            let civil = ::jiff::civil::DateTime::new(i16::try_from(year).ok()?, month as i8, day as i8, hour as i8, minute as i8, second as i8, nanos as i32).ok()?;
            civil.to_zoned_datetime(TimeZone::fixed(offset)).ok().map(Zoned)
        }
    }

    times! {
        Zoned<::jiff::ZonedDateTime> => |v| Parts {
            date: Some((i32::from(v.0.year()), v.0.month() as u8, v.0.day() as u8)),
            clock: Some((v.0.hour() as u8, v.0.minute() as u8, v.0.second() as u8, v.0.subsec_nanosecond() as u32)),
            east: Some(v.0.offset().seconds()),
        },
    }
}

/// Where a row holds each of its statement's columns.
#[doc(hidden)]
pub struct Places(Option<Vec<usize>>);

impl Places {
    /// Finds each of the statement's columns in the first of its rows, by name.
    fn find(row: &Row, columns: &[&str]) -> Result<Places> {
        crate::find(row.columns().iter().map(|column| column.name()), columns.iter().copied()).map(Places).map_err(|(name, why)| column(&name, why.unwrap_or("this database's result has no column of this name")))
    }

    fn at(&self, index: usize) -> usize {
        self.0.as_ref().map_or(index, |places| places[index])
    }

    pub fn read_opt<T: TdsRead>(&self, row: &Row, index: usize) -> Result<Option<T>> {
        let at = self.at(index);
        let found = &row.columns()[at];
        T::read(found.column_type(), row.get_column_data(at)?).map_err(|e| column(found.name(), e))
    }

    pub fn read<T: TdsRead>(&self, row: &Row, index: usize) -> Result<T> {
        self.read_opt(row, index)?.ok_or_else(|| column(row.columns()[self.at(index)].name(), "it is NULL, where Reylo inferred it never is"))
    }
}

/// A row, as the query's own.
pub(crate) type Decode<T> = fn(&Row, &Places) -> Result<T>;

/// The next row of the statement's result. What follows its rows is read too, so that an error after them is the
/// query's.
async fn next(items: &mut CommandStream<'_>) -> Result<Option<Row>> {
    while let Some(item) = items.try_next().await? {
        match item {
            CommandItem::Row(row) if row.result_index() == 0 => return Ok(Some(row)),
            CommandItem::Metadata(result) if result.result_index() > 0 => return Err(refused(items, Error::UnexpectedResult).await),
            _ => {}
        }
    }
    Ok(None)
}

/// `why`, once the rest of the result is read: a transaction that ends in it is otherwise one the driver goes on
/// naming to the server, which then refuses the client's every statement.
async fn refused(items: &mut CommandStream<'_>, why: Error) -> Error {
    while let Ok(Some(_)) = items.try_next().await {}
    why
}

/// The UUID a column holds, for a field of the crate's own row declared a `Uuid`.
#[cfg(feature = "uuid")]
#[doc(hidden)]
pub fn uuid<T: crate::uuids::HoldsUuid>(held: Result<T>, name: &str, sql: &str) -> Result<T::Uuid> {
    held?.uuid().map_err(|source| column(name, format!("{source}, in the query `{sql}`")))
}

/// The statement's one row.
#[doc(hidden)]
pub async fn exactly_one<C: Connection, T>(db: &mut C, sent: Sent<'_>, columns: &[&str], decode: Decode<T>) -> Result<T> {
    at_most_one(db, sent, columns, decode).await?.ok_or(Error::RowNotFound)
}

/// The statement's row if it returned one; a second is an [`UnexpectedRow`].
#[doc(hidden)]
pub async fn at_most_one<C: Connection, T>(db: &mut C, sent: Sent<'_>, columns: &[&str], decode: Decode<T>) -> Result<Option<T>> {
    let mut items = db.start(sent.command()?).await?;
    let Some(first) = next(&mut items).await? else { return Ok(None) };
    if next(&mut items).await?.is_some() {
        return Err(refused(&mut items, Error::UnexpectedRow(UnexpectedRow { sql: sent.sql })).await);
    }
    decode(&first, &Places::find(&first, columns)?).map(Some)
}

/// Every row the statement returned.
#[doc(hidden)]
pub async fn many<C: Connection, T>(db: &mut C, sent: Sent<'_>, columns: &[&str], decode: Decode<T>) -> Result<Vec<T>> {
    every(db, sent.command()?, columns, decode).await
}

/// Every row the call `command` returned.
pub(crate) async fn every<C: Connection, T>(db: &mut C, command: Command<'_>, columns: &[&str], decode: Decode<T>) -> Result<Vec<T>> {
    let mut items = db.start(command).await?;
    let (mut out, mut places) = (Vec::new(), None);
    while let Some(row) = next(&mut items).await? {
        match read(&row, &mut places, columns, decode) {
            Ok(value) => out.push(value),
            Err(why) => return Err(refused(&mut items, why).await),
        }
    }
    Ok(out)
}

/// A row, by where its statement's first held each column.
fn read<T>(row: &Row, places: &mut Option<Places>, columns: &[&str], decode: Decode<T>) -> Result<T> {
    let places = match places {
        Some(places) => places,
        none => none.insert(Places::find(row, columns)?),
    };
    decode(row, places)
}

/// How many rows a statement that returns none wrote: its last count, since a trigger's own come before it. The
/// driver counts 0 for a statement that counts nothing too, as a `commit`, so that a batch's is the last that
/// isn't 0.
#[doc(hidden)]
pub async fn affected<C: Connection>(db: &mut C, sent: Sent<'_>, batch: bool) -> Result<u64> {
    let mut items = db.start(sent.command()?).await?;
    let mut count = 0;
    while let Some(item) = items.try_next().await? {
        match item {
            CommandItem::RowsAffected(rows) if rows > 0 || !batch => count = rows,
            _ => {}
        }
    }
    Ok(count)
}

/// The statement's rows, each decoded as it arrives.
#[doc(hidden)]
pub fn stream<'e, C: Connection, T: Send + 'e>(db: &'e mut C, sent: Result<Command<'static>>, columns: &'static [&'static str], decode: Decode<T>) -> BoxStream<'e, Result<T>> {
    enum State<'e, C> {
        Start(&'e mut C, Result<Command<'static>>),
        Rows(CommandStream<'e>, Option<Places>),
    }
    Box::pin(futures_util::stream::try_unfold(State::Start(db, sent), move |state| async move {
        let (mut items, mut places) = match state {
            State::Start(db, sent) => (db.start(sent?).await?, None),
            State::Rows(items, places) => (items, places),
        };
        let Some(row) = next(&mut items).await? else { return Ok(None) };
        match read(&row, &mut places, columns, decode) {
            Ok(value) => Ok(Some((value, State::Rows(items, places)))),
            Err(why) => Err(refused(&mut items, why).await),
        }
    }))
}

#[cfg(all(test, any(feature = "chrono", feature = "_time")))]
mod tests {
    use super::*;

    fn held(declared: Declared, value: Value<'_>) -> std::result::Result<(String, ColumnData<'_>), String> {
        declared.hold(value).map(|(ty, data)| (ty.into_owned(), data)).map_err(|e| e.to_string())
    }

    fn declared(declared: Declared, value: Value<'_>) -> String {
        held(declared, value).unwrap().0
    }

    #[test]
    fn a_days_number_is_its_date() {
        for (date, days) in [((1, 1, 1), 0), ((1, 3, 1), 59), ((1900, 1, 1), DAY_1900), ((2000, 2, 29), 730_178), ((9999, 12, 31), 3_652_058)] {
            assert_eq!((day(date).unwrap(), date_of(days)), (days, date));
        }
        assert!((0..3_652_059).step_by(97).all(|days| day(date_of(days)).unwrap() == days));
        assert!(day((0, 12, 31)).is_err() && day((10_000, 1, 1)).is_err());
    }

    #[test]
    fn text_is_declared_as_its_column_unless_that_would_cut_it() {
        let text = |declared: Declared, value: &'static str| self::declared(declared, Value::Text(value.into()));
        let (narrow, wide, bytes) = (|most, page| Declared::Narrow { most, kept: false, page }, |most| Declared::Wide { most, kept: false }, |most| Declared::Bytes { most, kept: false });
        assert_eq!([(20, "ada"), (2, "ada"), (0, "ada"), (2, "éß"), (1, "éß")].map(|(most, value)| text(narrow(most, "windows-1252"), value)), ["varchar(20)", "varchar(max)", "varchar(max)", "varchar(2)", "varchar(max)"]);
        // By the bytes of its page.
        assert_eq!([("UTF-8", "éß"), ("Windows-31J", "李ｱ"), ("GBK", "李€")].map(|(page, value)| text(narrow(3, page), value)), ["varchar(max)", "varchar(3)", "varchar(3)"]);
        assert_eq!((text(wide(1), "é"), text(wide(1), "😀"), text(wide(10), "")), ("nvarchar(1)".into(), "nvarchar(max)".into(), "nvarchar(max)".into()));
        assert_eq!(self::declared(bytes(2), Value::Bytes([1, 2, 3][..].into())), "varbinary(max)");
        assert_eq!((self::declared(narrow(20, ""), Value::Null), held(bytes(4), Value::Null).unwrap()), ("varchar(20)".into(), ("varbinary(4)".into(), ColumnData::Binary(None))));
    }

    #[test]
    fn text_its_page_lacks_or_its_cast_would_cut_is_refused() {
        let refused = |declared: Declared, value: Value<'static>| held(declared, value).unwrap_err();
        for (page, value, c) in [("windows-1252", "Łódź", "Ł (U+0141), which the database's code page doesn't have"), ("Windows-31J", "é李", "é"), ("Big5", "a😀", "😀"), ("Windows-31J", "日¥", "¥"), ("Big5", "中Я", "Я"), ("GBK", "中€ḿ", "ḿ"), ("IBM850", "é", "é (U+00E9), which the database's code page may not have"), ("", "é", "é")] {
            let why = refused(Declared::Narrow { most: 20, kept: false, page }, Value::Text(value.into()));
            assert!(why.starts_with(&format!("it has the character {c}")), "{why}");
        }
        let latin = Declared::Narrow { most: 2, kept: true, page: "windows-1252" };
        assert_eq!((declared(latin, Value::Text("éß".into())), refused(latin, Value::Text("éß ".into()))), ("varchar(2)".into(), "its cast to varchar(2) would cut it".into()));
        assert_eq!(refused(Declared::Wide { most: 1, kept: true }, Value::Text("😀".into())), "its cast to nvarchar(1) would cut it");
        assert_eq!(refused(Declared::Bytes { most: 2, kept: true }, Value::Bytes([1, 2, 3][..].into())), "its cast to varbinary(2) would cut it");
        assert_eq!(declared(Declared::Wide { most: 0, kept: true }, Value::Text("long".into())), "nvarchar(max)");
    }

    #[test]
    fn a_factor_is_declared_by_its_digits() {
        let of = |digits: &str| declared(Declared::Number, Value::Decimal(digits.into()));
        assert_eq!(["1.08347", "100", "-0.0725", "0", "12345678901234567890.5"].map(of), ["decimal(16, 14)", "decimal(16, 12)", "decimal(16, 15)", "decimal(16, 15)", "decimal(22, 1)"]);
        assert_eq!([format!("0.{}1", "0".repeat(37)), "9".repeat(38)].map(|digits| of(&digits)), ["decimal(38, 38)", "decimal(38, 0)"]);
    }

    #[cfg(feature = "bigdecimal")]
    #[test]
    fn a_decimal_of_any_exponent_is_its_digits_or_refused() {
        let of = |text: &str| match text.parse::<::bigdecimal::BigDecimal>().unwrap().value() {
            Ok(Value::Decimal(digits)) => digits,
            other => format!("{:?}", other.map_err(|e| e.to_string()).unwrap_err()),
        };
        assert_eq!(["0", "0e50", "-1.50", "12e3", "1e37", "1e-38", "-0.05", "100.001"].map(of), ["0".into(), "0".into(), "-1.5".into(), "12000".into(), format!("1{}", "0".repeat(37)), format!("0.{}1", "0".repeat(37)), "-0.05".into(), "100.001".to_string()]);
        for past in ["1e38", "1e-39", "1e9223372036854775807", "1e-9223372036854775807", "1.00000000000000000000000000000000000001", "123456789012345678901234567890123456789"] {
            assert!(of(past).contains("hold 38 digits"), "{past}");
        }
    }

    #[test]
    fn a_decimal_is_compared_as_the_number_it_is_or_refused() {
        let price = |kept| Declared::Decimal { name: "decimal(6, 2)", whole: 4, scale: 2, kept };
        let of = |digits: &str| Value::Decimal(digits.into());
        for (digits, ty) in [("1234.50", "decimal(6, 2)"), ("-0012.5000", "decimal(6, 2)"), ("1.505", "decimal(8, 3)"), ("12345", "decimal(8, 2)"), ("0", "decimal(6, 2)")] {
            assert_eq!(declared(price(false), of(digits)), ty, "{digits}");
        }
        assert_eq!(declared(price(false), of("0.00000000000000000000000000000000000001")), "decimal(38, 38)");
        assert_eq!(declared(price(true), of("1.500")), "decimal(6, 2)");
        assert!(held(price(true), of("1.505")).unwrap_err().contains("would be rounded") && held(price(true), of("12345")).unwrap_err().contains("too large"));
    }

    #[test]
    fn a_time_is_its_columns_or_a_finer_one_that_holds_it() {
        let at = |nanos| Value::Time(Parts { date: Some((2026, 10, 20)), clock: Some((23, 59, 59, nanos)), east: None });
        let clock = |value: (String, ColumnData<'static>)| match value {
            (ty, ColumnData::DateTime2(Some(v))) => (ty, date_of(i64::from(v.date().days())), clock_of(seven(v.time()))),
            other => panic!("{other:?}"),
        };
        let legacy = |name, kept, nanos| clock(held(Declared::Moment { name, kept }, at(nanos)).unwrap());
        let day = (2026, 10, 20);
        assert_eq!(legacy("datetime", false, 997_000_000), ("datetime".into(), day, (23, 59, 59, 997_000_000)));
        assert_eq!(legacy("datetime", false, 998_000_000), ("datetime2".into(), day, (23, 59, 59, 998_000_000)));
        assert_eq!(legacy("datetime", true, 999_999_999), ("datetime".into(), day, (23, 59, 59, 997_000_000)));
        assert_eq!((legacy("smalldatetime", true, 1).2, legacy("smalldatetime", false, 0).0), ((23, 59, 0, 0), "datetime2".into()));
        // Cut to the digits a result takes, never up to the next second.
        let kept = Declared::Clock { name: "datetime2(3)", kept: Some(3) };
        assert_eq!(clock(held(kept, at(999_999_999)).unwrap()).2, (23, 59, 59, 999_000_000));
        assert_eq!(clock(held(Declared::Clock { name: "datetime2", kept: None }, at(123_456_789)).unwrap()).2, (23, 59, 59, 123_456_700));
        let old = Value::Time(Parts { date: Some((1700, 1, 1)), clock: Some((0, 0, 0, 0)), east: None });
        assert_eq!(declared(Declared::Moment { name: "datetime", kept: true }, old), "datetime2");
    }

    #[test]
    fn an_offset_is_kept_beside_the_instant() {
        let offset = Declared::Clock { name: "datetimeoffset", kept: None };
        let written = Parts { date: Some((2026, 1, 1)), clock: Some((0, 30, 0, 0)), east: Some(5 * 3600 + 1800) };
        let (_, data) = held(offset, Value::Time(written)).unwrap();
        let ColumnData::DateTimeOffset(Some(v)) = &data else { panic!("{data:?}") };
        assert_eq!((date_of(i64::from(v.datetime2().date().days())), clock_of(seven(v.datetime2().time())), v.offset()), ((2025, 12, 31), (19, 0, 0, 0), 330));
        assert_eq!(parts(ColumnType::DatetimeOffsetn, &data).unwrap(), Some(written));
        for east in [30, 15 * 3600] {
            assert!(held(offset, Value::Time(Parts { east: Some(east), ..written })).unwrap_err().contains("whole minutes"));
        }
        // An instant before the first SQL Server keeps in UTC.
        assert!(held(offset, Value::Time(Parts { date: Some((1, 1, 1)), ..written })).is_err());
    }

    #[test]
    fn a_datetime_s_ticks_are_the_milliseconds_the_server_writes() {
        let read = |ticks| parts(ColumnType::Datetimen, &ColumnData::DateTime(Some(tiberius::time::DateTime::new(0, ticks)))).unwrap().unwrap();
        assert_eq!((read(0).clock, read(1).clock, read(2).clock, read(3).clock), (Some((0, 0, 0, 0)), Some((0, 0, 0, 3_000_000)), Some((0, 0, 0, 7_000_000)), Some((0, 0, 0, 10_000_000))));
        assert_eq!((read(25_919_999).clock, read(0).date), (Some((23, 59, 59, 997_000_000)), Some((1900, 1, 1))));
    }

    #[cfg(feature = "migrate")]
    #[test]
    fn a_migration_s_run_reads_a_value_as_its_text() {
        let stamp = DateTime2::new(Date::new(day((2026, 1, 1)).unwrap() as u32), Time::new(5, 3));
        let read = |data| text(ColumnType::Null, &data).unwrap();
        assert_eq!(read(ColumnData::DateTime2(Some(stamp))), "2026-01-01 00:00:00.005");
        assert_eq!(read(ColumnData::DateTimeOffset(Some(DateTimeOffset::new(stamp, -90)))), "2025-12-31 22:30:00.005 -01:30");
        assert_eq!((read(ColumnData::Time(Some(Time::new(3600, 0)))), read(ColumnData::Date(Some(Date::new(0))))), ("01:00:00".into(), "0001-01-01".into()));
        assert_eq!((read(ColumnData::Bit(Some(true))), read(ColumnData::Binary(Some(vec![0, 255].into())))), ("1".into(), "\\x00ff".into()));
        assert_eq!(text(ColumnType::Null, &ColumnData::DateTime2(None)), None);
    }

    #[cfg(any(feature = "rust_decimal", feature = "bigdecimal"))]
    #[test]
    fn money_reads_to_the_last_digit_or_is_refused() {
        let read = |amount| exact(ColumnType::Money, &ColumnData::F64(Some(amount))).map(Option::unwrap).map_err(drop);
        let edges = [0i64, 1, -1, 12_345, 2_147_483_647, 5_497_558_138_879_999, -5_497_558_138_879_999, 2_750_000_000_000_004];
        // And amounts from all over the range, by steps of a prime.
        for scaled in edges.into_iter().chain((1..20_000).map(|i| i * 274_877_906_951 % 5_497_558_138_880_000)) {
            assert_eq!(read(scaled as f64 / 1e4), Ok(digits_of(scaled.into(), 4)), "{scaled}");
        }
        assert_eq!((read(922_337_203_685_477.6), read(-0.5)), (Err(()), Ok("-0.5000".into())));
        assert_eq!((digits_of(-5, 2), digits_of(120, 0), digits_of(0, 3)), ("-0.05".into(), "120".into(), "0.000".into()));
        assert!(exact(ColumnType::Floatn, &ColumnData::F64(Some(1.5))).is_err() && f64::read(ColumnType::Money4, &ColumnData::F64(Some(1.5))).is_err());
    }
}
