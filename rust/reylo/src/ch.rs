//! Queries on the `clickhouse` crate 0.15. Reylo reads every value itself, from
//! `RowBinaryWithNamesAndTypes`, whose first bytes name each column's type. So a column that has another type
//! than when the query was typed is an error before a row is read, unless the field holds every value of it.
//!
//! A parameter goes as the text its type is read from (`{name:Type}`). ClickHouse wraps an integer its type
//! doesn't hold, cuts a decimal and reads a date out of its range as another, all with no error. So each value
//! is held to its type first.

use crate::moment::{self, clock_of, date_of, Parts};
use crate::text::{plain, What};
use crate::{BoxError, UnexpectedRow};
use ::clickhouse::query::BytesCursor;
use ::clickhouse::types::{Int256, UInt256};
use ::clickhouse::Client;
use futures_core::stream::BoxStream;
use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr};

/// Why a query on ClickHouse failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The `clickhouse` crate's own error: the server's, or the connection's.
    ClickHouse(::clickhouse::error::Error),
    /// The statement returned no row, where it returns one.
    RowNotFound,
    /// The statement returned a second row, where Reylo inferred at most one.
    UnexpectedRow(UnexpectedRow),
    /// A parameter ClickHouse has no such value of, refused before the statement is sent.
    #[non_exhaustive]
    Parameter { name: String, source: BoxError },
    /// A column that can't be read: its value has no Rust value of the field's type, or this server's column
    /// isn't the one the query was typed with.
    #[non_exhaustive]
    Column { name: String, source: BoxError },
    /// A query that can't run as it was built, as a count of a page.
    Query(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
type Checked = std::result::Result<(), BoxError>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::ClickHouse(e) => e.fmt(f),
            Error::RowNotFound => f.write_str("the statement returned no row, where it returns one"),
            Error::UnexpectedRow(e) => e.fmt(f),
            Error::Parameter { name, source } => write!(f, "the parameter {name}: {source}"),
            Error::Column { name, source } => write!(f, "column {name}: {source}"),
            Error::Query(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::ClickHouse(e) => Some(e),
            Error::RowNotFound | Error::Query(_) => None,
            Error::UnexpectedRow(e) => Some(e),
            Error::Parameter { source, .. } | Error::Column { source, .. } => Some(&**source),
        }
    }
}

impl From<::clickhouse::error::Error> for Error {
    fn from(e: ::clickhouse::error::Error) -> Self {
        Error::ClickHouse(match e {
            ::clickhouse::error::Error::BadResponse(text) => ::clickhouse::error::Error::BadResponse(said(&text).to_string()),
            e => e,
        })
    }
}

/// The server's message in the answer of a statement that failed, `Code: 395. DB::Exception: …`: a compressed one
/// that never began to arrive has the rows the server had ready before it.
fn said(answer: &str) -> &str {
    let begins = |at: &usize| answer[*at..].trim_start_matches("Code: ").trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(". DB::");
    answer.match_indices("Code: ").map(|(at, _)| at).find(begins).map_or(answer, |at| &answer[at..])
}

fn column(name: &str, source: impl Into<BoxError>) -> Error {
    Error::Column { name: name.into(), source: source.into() }
}

fn decoding(why: impl Into<BoxError>) -> Error {
    Error::ClickHouse(::clickhouse::error::Error::DataFormat(why.into()))
}

// --- Types --------------------------------------------------------------------------------------------------

/// A type as its values are read and written, by the name ClickHouse writes for it.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    Bool,
    Int { bits: u32, signed: bool },
    /// Of 16, 32 or 64 bits.
    Float(u32),
    Decimal { precision: u32, scale: u32 },
    String,
    Fixed(usize),
    Uuid,
    Ipv4,
    Ipv6,
    /// A `Date`, or a `Date32`, which reaches further.
    Date { wide: bool },
    /// A `DateTime`, of whole seconds, or a `DateTime64` of so many digits after them, and whether its type
    /// names UTC as its zone.
    Instant { digits: Option<u32>, utc: bool },
    Enum { wide: bool, labels: Vec<(i16, String)> },
    Nullable(Box<Ty>),
    Array(Box<Ty>),
    /// Its elements, each with its name, or none.
    Tuple(Vec<(String, Ty)>),
    /// Its entries, each a [`Ty::Entry`].
    Map(Box<Ty>),
    Entry(Box<(Ty, Ty)>),
    /// Its types, each with its name ([`Ty::name`]).
    Variant(Vec<(String, Ty)>),
    /// The type of a NULL alone, and of an empty array's elements.
    Nothing,
    /// One Reylo reads no value of.
    Other,
}

/// Reads a type's name.
struct Parser<'a> {
    text: &'a str,
}

impl Parser<'_> {
    fn eat(&mut self, token: char) -> Option<()> {
        self.text = self.text.trim_start().strip_prefix(token)?;
        Some(())
    }

    fn at(&self, token: char) -> bool {
        self.text.trim_start().starts_with(token)
    }

    /// A name: letters, digits and `_`, or anything in backquotes or double quotes.
    fn name(&mut self) -> Option<String> {
        self.text = self.text.trim_start();
        match self.text.chars().next()? {
            quote @ ('`' | '"') => self.quoted(quote),
            _ => {
                let end = self.text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(self.text.len());
                let (name, rest) = self.text.split_at(end);
                self.text = rest;
                (!name.is_empty()).then(|| name.to_string())
            }
        }
    }

    /// The text between two of `quote`, unescaped. A label's bytes that are no UTF-8 are escaped as `\xFF` each.
    fn quoted(&mut self, quote: char) -> Option<String> {
        self.eat(quote)?;
        let (mut out, mut chars) = (String::new(), self.text.char_indices());
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' => {
                    let (at, escaped) = chars.next()?;
                    out.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '0' => '\0',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'a' => '\u{7}',
                        'v' => '\u{b}',
                        'e' => '\u{1b}',
                        'x' => {
                            chars.nth(1)?;
                            char::from(u8::from_str_radix(self.text.get(at + 1..at + 3)?, 16).ok().filter(u8::is_ascii)?)
                        }
                        other => other,
                    });
                }
                _ if c == quote => {
                    self.text = &self.text[at + c.len_utf8()..];
                    // Two of them inside are one.
                    if !self.text.starts_with(quote) {
                        return Some(out);
                    }
                    out.push(quote);
                    self.text = &self.text[quote.len_utf8()..];
                    chars = self.text.char_indices();
                }
                _ => out.push(c),
            }
        }
        None
    }

    fn number<T: std::str::FromStr>(&mut self) -> Option<T> {
        self.text = self.text.trim_start();
        let end = self.text.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(self.text.len());
        let (number, rest) = self.text.split_at(end);
        self.text = rest;
        number.parse().ok()
    }

    /// What `item` reads of each argument in the parentheses that open here.
    fn arguments<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        self.eat('(')?;
        let mut items = Vec::new();
        while !self.at(')') {
            items.push(item(self)?);
            if !self.at(')') {
                self.eat(',')?;
            }
        }
        self.eat(')')?;
        Some(items)
    }

    /// The one type in the parentheses that open here.
    fn inside(&mut self) -> Option<Box<Ty>> {
        <[Ty; 1]>::try_from(self.arguments(Self::ty)?).ok().map(|[ty]| Box::new(ty))
    }

    /// The text up to the `,` or `)` that ends an argument, past its own parentheses and quotes.
    fn skip(&mut self) -> Option<()> {
        loop {
            self.text = self.text.trim_start();
            match self.text.chars().next()? {
                ',' | ')' => return Some(()),
                '(' => drop(self.arguments(Self::skip)?),
                quote @ ('\'' | '`' | '"') => drop(self.quoted(quote)?),
                c => self.text = &self.text[c.len_utf8()..],
            }
        }
    }

    /// The members of a `Tuple` or a `Nested`, each a type or a name and its type.
    fn members(&mut self) -> Option<Vec<(String, Ty)>> {
        self.arguments(|p| {
            let start = p.text;
            let name = p.name()?;
            if p.at(',') || p.at(')') || p.at('(') {
                p.text = start;
                return Some((String::new(), p.ty()?));
            }
            Some((name, p.ty()?))
        })
    }

    fn ty(&mut self) -> Option<Ty> {
        let name = self.name()?;
        let point = || Ty::Tuple(vec![(String::new(), Ty::Float(64)), (String::new(), Ty::Float(64))]);
        let list = |depth: usize| (0..depth).fold(point(), |of, _| Ty::Array(Box::new(of)));
        Some(match name.as_str() {
            "Bool" => Ty::Bool,
            "BFloat16" => Ty::Float(16),
            "Float32" => Ty::Float(32),
            "Float64" => Ty::Float(64),
            "Decimal" => match self.arguments(Self::number)?[..] {
                [precision, scale] => Ty::Decimal { precision, scale },
                [precision] => Ty::Decimal { precision, scale: 0 },
                _ => return None,
            },
            "Decimal32" | "Decimal64" | "Decimal128" | "Decimal256" => {
                let precision = match &name[7..] { "32" => 9, "64" => 18, "128" => 38, _ => 76 };
                Ty::Decimal { precision, scale: *self.arguments(Self::number)?.first()? }
            }
            "String" => Ty::String,
            "FixedString" => Ty::Fixed(*self.arguments(Self::number)?.first()?),
            "UUID" => Ty::Uuid,
            "IPv4" => Ty::Ipv4,
            "IPv6" => Ty::Ipv6,
            "Date" => Ty::Date { wide: false },
            "Date32" => Ty::Date { wide: true },
            "DateTime" | "DateTime64" => {
                let (mut digits, mut utc) = ((name == "DateTime64").then_some(3), false);
                if self.at('(') {
                    self.arguments(|p| {
                        if p.at('\'') {
                            let zone = p.quoted('\'')?;
                            utc = matches!(zone.strip_prefix("Etc/").unwrap_or(&zone), "UTC" | "UCT" | "GMT" | "Zulu" | "Universal" | "Greenwich");
                        } else {
                            // `DateTime(3)` is `DateTime64(3)`.
                            digits = Some(p.number()?);
                        }
                        Some(())
                    })?;
                }
                if digits > Some(9) {
                    return None;
                }
                Ty::Instant { digits, utc }
            }
            "Enum8" | "Enum16" => Ty::Enum {
                wide: name == "Enum16",
                labels: self.arguments(|p| {
                    let label = p.quoted('\'')?;
                    p.eat('=')?;
                    Some((p.number()?, label))
                })?,
            },
            "Nullable" => Ty::Nullable(self.inside()?),
            "LowCardinality" => *self.inside()?,
            // The function's name with its parameters, and then the type of what it holds.
            "SimpleAggregateFunction" => {
                let mut held = None;
                self.arguments(|p| if held.is_none() { p.skip().map(|()| held = Some(None)) } else { p.ty().map(|ty| held = Some(Some(ty))) })?;
                held??
            }
            "Array" => Ty::Array(self.inside()?),
            "Tuple" => Ty::Tuple(self.members()?),
            "Nested" => Ty::Array(Box::new(Ty::Tuple(self.members()?))),
            "Map" => {
                let [key, value] = <[Ty; 2]>::try_from(self.arguments(Self::ty)?).ok()?;
                Ty::Map(Box::new(Ty::Entry(Box::new((key, value)))))
            }
            "Variant" => Ty::Variant(self.arguments(|p| {
                let from = p.text.trim_start();
                let ty = p.ty()?;
                let written = from[..from.len() - p.text.len()].trim_end();
                // A `Ring` is a `LineString` but for its name.
                Some((if written.contains('(') { ty.name() } else { written.to_string() }, ty))
            })?),
            "Point" => point(),
            "Ring" | "LineString" => list(1),
            "Polygon" | "MultiLineString" => list(2),
            "MultiPolygon" => list(3),
            "Nothing" => Ty::Nothing,
            _ => {
                if let Some((signed, bits)) = name.strip_prefix("Int").map(|bits| (true, bits)).or_else(|| Some((false, name.strip_prefix("UInt")?))) {
                    if let Ok(bits @ (8 | 16 | 32 | 64 | 128 | 256)) = bits.parse() {
                        return Some(Ty::Int { bits, signed });
                    }
                }
                if self.at('(') {
                    self.arguments(Self::skip)?;
                }
                Ty::Other
            }
        })
    }
}

impl Ty {
    fn parse(text: &str) -> Option<Ty> {
        let mut parser = Parser { text };
        parser.ty().filter(|_| parser.text.trim().is_empty())
    }

    /// Its name as the engine writes one: a time without its zone, an Enum's labels without their numbers, and a
    /// decimal of the most digits its integer has, since arithmetic gives it more than its type names.
    fn name(&self) -> String {
        let all = |types: Vec<String>| types.join(", ");
        match self {
            Ty::Decimal { precision, scale } => format!("Decimal({}, {scale})", match decimal_bits(*precision) { 32 => 10, 64 => 19, 128 => 39, _ => 76 }),
            Ty::Fixed(size) => format!("FixedString({size})"),
            Ty::Instant { digits: Some(digits), .. } => format!("DateTime64({digits})"),
            Ty::Enum { labels, .. } => {
                let quoted = |label: &str| format!("'{}'", label.replace('\\', "\\\\").replace('\'', "''").replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t").replace('\0', "\\0"));
                format!("{}({})", self.label(), all(labels.iter().map(|(_, label)| quoted(label)).collect()))
            }
            Ty::Nullable(of) | Ty::Array(of) => format!("{}({})", self.label(), of.name()),
            Ty::Map(of) => match &**of {
                Ty::Entry(of) => format!("Map({}, {})", of.0.name(), of.1.name()),
                of => of.name(),
            },
            Ty::Tuple(members) => format!("Tuple({})", all(members.iter().map(|(name, ty)| if name.is_empty() { ty.name() } else { format!("{name} {}", ty.name()) }).collect())),
            Ty::Variant(of) => format!("Variant({})", all(of.iter().map(|(name, _)| name.clone()).collect())),
            ty => ty.label().to_string(),
        }
    }

    /// Its name, without what is in its parentheses.
    fn label(&self) -> &'static str {
        match self {
            Ty::Bool => "Bool",
            Ty::Int { bits: 8, signed } => if *signed { "Int8" } else { "UInt8" },
            Ty::Int { bits: 16, signed } => if *signed { "Int16" } else { "UInt16" },
            Ty::Int { bits: 32, signed } => if *signed { "Int32" } else { "UInt32" },
            Ty::Int { bits: 64, signed } => if *signed { "Int64" } else { "UInt64" },
            Ty::Int { bits: 128, signed } => if *signed { "Int128" } else { "UInt128" },
            Ty::Int { signed, .. } => if *signed { "Int256" } else { "UInt256" },
            Ty::Float(16) => "BFloat16",
            Ty::Float(32) => "Float32",
            Ty::Float(_) => "Float64",
            Ty::Decimal { .. } => "Decimal",
            Ty::String => "String",
            Ty::Fixed(_) => "FixedString",
            Ty::Uuid => "UUID",
            Ty::Ipv4 => "IPv4",
            Ty::Ipv6 => "IPv6",
            Ty::Date { wide } => if *wide { "Date32" } else { "Date" },
            Ty::Instant { digits, .. } => if digits.is_some() { "DateTime64" } else { "DateTime" },
            Ty::Enum { wide, .. } => if *wide { "Enum16" } else { "Enum8" },
            Ty::Nullable(_) => "Nullable",
            Ty::Array(_) => "Array",
            Ty::Tuple(_) | Ty::Entry(_) => "Tuple",
            Ty::Map(_) => "Map",
            Ty::Variant(_) => "Variant",
            Ty::Nothing => "Nothing",
            Ty::Other => "",
        }
    }
}

// --- Rows ---------------------------------------------------------------------------------------------------

/// Why a value isn't read.
#[doc(hidden)]
#[derive(Debug)]
pub enum Stop {
    /// It goes on past the bytes that have arrived.
    Short,
    Wrong(BoxError),
}

pub(crate) type Read<T> = std::result::Result<T, Stop>;

fn wrong<T>(why: impl Into<BoxError>) -> Read<T> {
    Err(Stop::Wrong(why.into()))
}

/// The bytes of a result that aren't read yet.
#[doc(hidden)]
pub struct Input<'b>(&'b [u8]);

impl<'b> Input<'b> {
    fn take(&mut self, count: usize) -> Read<&'b [u8]> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or(Stop::Short)?;
        self.0 = rest;
        Ok(taken)
    }

    fn bytes<const N: usize>(&mut self) -> Read<[u8; N]> {
        self.take(N).map(|bytes| bytes.try_into().expect("as many as were taken"))
    }

    fn byte(&mut self) -> Read<u8> {
        self.bytes::<1>().map(|[byte]| byte)
    }

    /// A length: seven bits a byte, the low ones first.
    fn length(&mut self) -> Read<usize> {
        let mut length = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            length |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return usize::try_from(length).or_else(|_| wrong("a length past this machine's memory"));
            }
        }
        wrong("a length of more than 64 bits")
    }

    fn text(&mut self) -> Read<&'b str> {
        let length = self.length()?;
        std::str::from_utf8(self.take(length)?).or_else(|_| wrong("it holds bytes that aren't UTF-8 text: select it as text, as `hex(x)` or `base64Encode(x)`"))
    }

    /// An integer of up to 128 bits, its low byte first.
    fn integer(&mut self, bits: u32, signed: bool) -> Read<i128> {
        let bytes = self.take(bits as usize / 8)?;
        let fill = if signed && bytes.last().is_some_and(|byte| *byte >= 0x80) { 0xff } else { 0 };
        let mut whole = [fill; 16];
        whole[..bytes.len()].copy_from_slice(bytes);
        Ok(i128::from_le_bytes(whole))
    }

    /// Passes over a value.
    fn pass(&mut self, ty: &Ty) -> Read<()> {
        let size = match ty {
            Ty::Bool => 1,
            Ty::Int { bits, .. } | Ty::Float(bits) => *bits as usize / 8,
            Ty::Decimal { precision, .. } => decimal_bits(*precision) as usize / 8,
            Ty::String => self.length()?,
            Ty::Fixed(size) => *size,
            Ty::Uuid | Ty::Ipv6 => 16,
            Ty::Ipv4 => 4,
            Ty::Date { wide } => if *wide { 4 } else { 2 },
            Ty::Instant { digits, .. } => if digits.is_some() { 8 } else { 4 },
            Ty::Enum { wide, .. } => if *wide { 2 } else { 1 },
            Ty::Nullable(of) => return if self.byte()? == 0 { self.pass(of) } else { Ok(()) },
            Ty::Array(of) | Ty::Map(of) => {
                let length = self.length()?;
                return (0..length).try_for_each(|_| self.pass(of));
            }
            Ty::Tuple(members) => return members.iter().try_for_each(|(_, ty)| self.pass(ty)),
            Ty::Entry(of) => {
                self.pass(&of.0)?;
                return self.pass(&of.1);
            }
            Ty::Variant(members) => match self.byte()? {
                255 => 0,
                which => return members.get(usize::from(which)).map_or_else(|| wrong(OTHER_MEMBER), |(_, ty)| self.pass(ty)),
            },
            Ty::Nothing => 0,
            Ty::Other => return wrong("Reylo can't tell where a value of its type ends: name the columns the statement reads in place of `*`"),
        };
        self.take(size).map(drop)
    }
}

#[doc(hidden)]
pub fn other_member() -> Stop {
    Stop::Wrong(OTHER_MEMBER.into())
}

const OTHER_MEMBER: &str = "it is of a type its Variant doesn't name";

fn decimal_bits(precision: u32) -> u32 {
    match precision {
        0..=9 => 32,
        10..=18 => 64,
        19..=38 => 128,
        _ => 256,
    }
}

/// What reads a value, by the type the server says it has.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "`{Self}` is no type a ClickHouse column is read as")]
pub trait ChRead: Sized {
    /// Whether it is an enum of a Variant's types, which reads which of them a value is.
    const VARIANT: bool = false;
    /// Whether every value of `ty` is one of this type.
    fn takes(ty: &Ty) -> bool;
    fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self>;
}

/// The error of a value whose type [`ChRead::takes`] refused.
fn mistaken<T>(ty: &Ty) -> Read<T> {
    wrong(format!("a value of {ty:?} was read as another type's"))
}

impl ChRead for bool {
    fn takes(ty: &Ty) -> bool {
        *ty == Ty::Bool
    }
    fn read(_: &Ty, input: &mut Input<'_>) -> Read<Self> {
        input.byte().map(|byte| byte != 0)
    }
}

macro_rules! integers {
    ($($ty:ty),*) => {$(
        impl ChRead for $ty {
            fn takes(ty: &Ty) -> bool {
                let own = <$ty>::MIN != 0;
                match *ty {
                    // True and false are 1 and 0, as a branch of an `if` gives them.
                    Ty::Bool => true,
                    Ty::Int { bits, signed } if signed == own => bits <= <$ty>::BITS,
                    Ty::Int { bits, signed } => !signed && bits < <$ty>::BITS,
                    _ => false,
                }
            }
            fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
                match *ty {
                    Ty::Bool => input.byte().map(|byte| <$ty>::from(byte != 0)),
                    // The bits of a 128-bit one stand for the same number in an unsigned type.
                    Ty::Int { bits, signed } => input.integer(bits, signed).map(|v| v as $ty),
                    _ => mistaken(ty),
                }
            }
        }

        impl ChWrite for $ty {
            fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                match *ty {
                    Ty::Int { bits: <$ty>::BITS, signed } if signed == (<$ty>::MIN != 0) => out.plain(self),
                    _ => none_of(self, ty),
                }
            }
        }
    )*};
}
integers!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);

macro_rules! wide_integers {
    ($($ty:ty: $signed:literal),*) => {$(
        impl ChRead for $ty {
            fn takes(ty: &Ty) -> bool {
                *ty == Ty::Int { bits: 256, signed: $signed }
            }
            fn read(_: &Ty, input: &mut Input<'_>) -> Read<Self> {
                input.bytes().map(<$ty>::from_le_bytes)
            }
        }

        impl ChWrite for $ty {
            fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                if Self::takes(ty) { out.plain(self) } else { none_of(self, ty) }
            }
        }
    )*};
}
wide_integers!(Int256: true, UInt256: false);

/// The whole numbers a float of `bits` holds each of.
fn whole_in_float(ty: &Ty, digits: u32) -> bool {
    matches!(*ty, Ty::Int { bits, signed } if bits - u32::from(signed) <= digits)
}

fn float(ty: &Ty, input: &mut Input<'_>) -> Read<f64> {
    Ok(match *ty {
        Ty::Float(16) => f64::from(f32::from_bits(u32::from(u16::from_le_bytes(input.bytes()?)) << 16)),
        Ty::Float(32) => f64::from(f32::from_le_bytes(input.bytes()?)),
        Ty::Float(_) => f64::from_le_bytes(input.bytes()?),
        Ty::Int { bits, signed } => input.integer(bits, signed)? as f64,
        _ => return mistaken(ty),
    })
}

impl ChRead for f64 {
    fn takes(ty: &Ty) -> bool {
        matches!(ty, Ty::Float(_)) || whole_in_float(ty, 53)
    }
    fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
        float(ty, input)
    }
}

impl ChRead for f32 {
    fn takes(ty: &Ty) -> bool {
        matches!(ty, Ty::Float(16 | 32)) || whole_in_float(ty, 24)
    }
    fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
        match ty {
            // As it is, since a NaN's bits may change on the way through an f64.
            Ty::Float(32) => input.bytes().map(f32::from_le_bytes),
            _ => float(ty, input).map(|v| v as f32),
        }
    }
}

impl ChRead for String {
    /// An Enum's label too, since one of a single label is text, and the text of a decimal, a date or a time where
    /// the project file asks for it (`crate::text`).
    fn takes(ty: &Ty) -> bool {
        matches!(ty, Ty::String | Ty::Enum { .. } | Ty::Decimal { .. } | Ty::Date { .. } | Ty::Instant { .. })
    }
    fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
        match ty {
            Ty::Enum { wide, labels } => label(*wide, labels, input).map(String::from),
            // Without the zeros at its end, as ClickHouse writes one.
            Ty::Decimal { .. } => digits(ty, input).map(|digits| if digits.contains('.') { digits.trim_end_matches('0').trim_end_matches('.').to_owned() } else { digits }),
            Ty::Date { .. } => days(ty, input).map(|days| Parts { date: Some(date_of(i64::from(days) + DAY_1970)), ..Parts::default() }.iso("", 0)),
            Ty::Instant { digits, .. } => {
                let (seconds, nanos) = instant(ty, input)?;
                let (hour, minute, second, _) = clock_of(seconds.rem_euclid(86_400) * 1_000_000);
                let at = Parts { date: Some(date_of(seconds.div_euclid(86_400) + DAY_1970)), clock: Some((hour, minute, second, nanos)), east: Some(0) };
                Ok(at.iso("Z", digits.unwrap_or(0) as u8))
            }
            _ => input.text().map(String::from),
        }
    }
}

/// The label of an Enum's value.
fn label<'t>(wide: bool, labels: &'t [(i16, String)], input: &mut Input<'_>) -> Read<&'t str> {
    let number = if wide { i16::from_le_bytes(input.bytes()?) } else { i16::from(input.byte()? as i8) };
    let label = labels.iter().find(|(value, _)| *value == number).map(|(_, label)| label.as_str());
    label.map_or_else(|| wrong(format!("it holds the number {number}, which its type names no label for")), Ok)
}

impl<const N: usize> ChRead for [u8; N] {
    fn takes(ty: &Ty) -> bool {
        *ty == Ty::Fixed(N)
    }
    fn read(_: &Ty, input: &mut Input<'_>) -> Read<Self> {
        input.bytes()
    }
}

impl ChRead for Ipv4Addr {
    fn takes(ty: &Ty) -> bool {
        *ty == Ty::Ipv4
    }
    fn read(_: &Ty, input: &mut Input<'_>) -> Read<Self> {
        input.bytes().map(|bytes| u32::from_le_bytes(bytes).into())
    }
}

impl ChRead for Ipv6Addr {
    fn takes(ty: &Ty) -> bool {
        *ty == Ty::Ipv6
    }
    fn read(_: &Ty, input: &mut Input<'_>) -> Read<Self> {
        input.bytes::<16>().map(Self::from)
    }
}

#[cfg(feature = "uuid")]
impl ChRead for ::uuid::Uuid {
    fn takes(ty: &Ty) -> bool {
        *ty == Ty::Uuid
    }
    /// Two halves of 64 bits, each with its low byte first.
    fn read(_: &Ty, input: &mut Input<'_>) -> Read<Self> {
        Ok(Self::from_u64_pair(u64::from_le_bytes(input.bytes()?), u64::from_le_bytes(input.bytes()?)))
    }
}

/// A decimal's digits, or a whole number's.
fn digits(ty: &Ty, input: &mut Input<'_>) -> Read<String> {
    let (bits, signed, scale) = match *ty {
        Ty::Decimal { precision, scale } => (decimal_bits(precision), true, scale as usize),
        Ty::Int { bits, signed } => (bits, signed, 0),
        _ => return mistaken(ty),
    };
    let whole = match (bits, signed) {
        (256, true) => Int256::from_le_bytes(input.bytes()?).to_string(),
        (256, false) => UInt256::from_le_bytes(input.bytes()?).to_string(),
        (128, false) => u128::from_le_bytes(input.bytes()?).to_string(),
        _ => input.integer(bits, signed)?.to_string(),
    };
    let (sign, digits) = whole.strip_prefix('-').map_or(("", whole.as_str()), |digits| ("-", digits));
    if scale == 0 {
        return Ok(whole);
    }
    let digits = format!("{digits:0>width$}", width = scale + 1);
    let (before, after) = digits.split_at(digits.len() - scale);
    Ok(format!("{sign}{before}.{after}"))
}

#[cfg(any(feature = "rust_decimal", feature = "bigdecimal"))]
macro_rules! decimals {
    ($($(#[$on:meta])* $ty:ty => |$digits:ident| $read:expr, |$v:ident| $text:expr;)*) => {$(
        $(#[$on])*
        impl ChRead for $ty {
            fn takes(ty: &Ty) -> bool {
                matches!(ty, Ty::Decimal { .. } | Ty::Int { .. })
            }
            fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
                let $digits = digits(ty, input)?;
                $read
            }
        }

        $(#[$on])*
        impl ChWrite for $ty {
            fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                let Ty::Decimal { precision, scale } = *ty else { return none_of(self, ty) };
                let $v = self;
                let digits = $text;
                crate::fit::digits(&digits, precision, scale as i32).map_err(|why| format!("it {why}"))?;
                out.plain(&digits)
            }
        }
    )*};
}
#[cfg(any(feature = "rust_decimal", feature = "bigdecimal"))]
decimals! {
    #[cfg(feature = "rust_decimal")]
    ::rust_decimal::Decimal => |digits| {
        // Its zeros past the 28th digit are ones a Decimal has no room for, and loses no value without.
        let shorter = || digits.contains('.').then(|| digits.trim_end_matches('0').trim_end_matches('.'));
        let read = Self::from_str_exact(&digits).ok().or_else(|| Self::from_str_exact(shorter()?).ok());
        read.map_or_else(|| wrong("the value is out of rust_decimal's range: read the column as text (`toString(x)`) to keep it"), Ok)
    }, |v| v.to_string();
    #[cfg(feature = "bigdecimal")]
    ::bigdecimal::BigDecimal => |digits| digits.parse().or_else(|_| wrong(format!("{digits:?} is no decimal"))), |v| crate::exact::plain(v, 76).ok_or("ClickHouse's decimals hold 76 digits, and this one has more")?;
}

impl<T: crate::Enum> ChRead for T {
    fn takes(ty: &Ty) -> bool {
        matches!(ty, Ty::Enum { labels, .. } if labels.iter().all(|(_, label)| T::from_label(label).is_some()))
    }
    fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
        let Ty::Enum { wide, labels } = ty else { return mistaken(ty) };
        let label = label(*wide, labels, input)?;
        T::from_label(label).map_or_else(|| wrong(format!("it holds {label:?}, which was no label of its type when the query was typed")), Ok)
    }
}

impl<T: ChRead> ChRead for Option<T> {
    fn takes(ty: &Ty) -> bool {
        match ty {
            Ty::Nothing => true,
            Ty::Nullable(of) => **of == Ty::Nothing || T::takes(of),
            // Types one Rust type reads all of, as two Enums.
            Ty::Variant(of) if !T::VARIANT => of.iter().all(|(_, ty)| T::takes(ty)),
            ty => T::takes(ty),
        }
    }
    fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
        match ty {
            Ty::Nothing => Ok(None),
            Ty::Nullable(of) => if input.byte()? == 0 { T::read(of, input).map(Some) } else { Ok(None) },
            // A Variant holds NULL with no Nullable around it.
            Ty::Variant(_) if *input.0.first().ok_or(Stop::Short)? == 255 => input.byte().map(|_| None),
            Ty::Variant(of) if !T::VARIANT => {
                let which = usize::from(input.byte()?);
                of.get(which).map_or_else(|| Err(other_member()), |(_, ty)| T::read(ty, input).map(Some))
            }
            ty => T::read(ty, input).map(Some),
        }
    }
}

impl<T: ChRead> ChRead for Vec<T> {
    fn takes(ty: &Ty) -> bool {
        matches!(ty, Ty::Array(of) | Ty::Map(of) if **of == Ty::Nothing || T::takes(of))
    }
    fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
        let (Ty::Array(of) | Ty::Map(of)) = ty else { return mistaken(ty) };
        let length = input.length()?;
        // As many as may have arrived, whatever the length says.
        let mut out = Vec::with_capacity(length.min(input.0.len()));
        for _ in 0..length {
            out.push(T::read(of, input)?);
        }
        Ok(out)
    }
}

/// What writes a parameter's text.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "`{Self}` is no type a ClickHouse parameter is written from")]
pub trait ChWrite {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked;
}

/// The text of a parameter.
#[doc(hidden)]
#[derive(Default)]
pub struct Text {
    out: String,
    /// Whether what is written stands in an array, a tuple or a map, where text is in quotes.
    inside: bool,
}

impl Text {
    fn plain(&mut self, value: impl fmt::Display) -> Checked {
        write!(self.out, "{value}").map_err(Into::into)
    }

    /// A value whose text needs no escape.
    fn quoted(&mut self, value: impl fmt::Display) -> Checked {
        if self.inside { self.plain(format_args!("'{value}'")) } else { self.plain(value) }
    }

    fn string(&mut self, text: &str) -> Checked {
        if self.inside {
            self.out.push('\'');
        }
        for c in text.chars() {
            match c {
                '\\' => self.out.push_str("\\\\"),
                '\t' => self.out.push_str("\\t"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\0' => self.out.push_str("\\0"),
                '\u{8}' => self.out.push_str("\\b"),
                '\u{c}' => self.out.push_str("\\f"),
                '\'' if self.inside => self.out.push_str("\\'"),
                c => self.out.push(c),
            }
        }
        if self.inside {
            self.out.push('\'');
        }
        Ok(())
    }

    fn null(&mut self) {
        self.out.push_str(if self.inside { "NULL" } else { "\\N" });
    }

    /// Values between two brackets.
    fn list(&mut self, open: char, close: char, count: usize, mut write: impl FnMut(&mut Self, usize) -> Checked) -> Checked {
        self.inside = true;
        self.out.push(open);
        for i in 0..count {
            if i > 0 {
                self.out.push(',');
            }
            write(self, i)?;
        }
        self.out.push(close);
        Ok(())
    }
}

/// The error of a value whose Rust type isn't its parameter's.
fn none_of(value: impl fmt::Debug, ty: &Ty) -> Checked {
    Err(format!("{value:?} is no value of its type ({ty:?})").into())
}

impl ChWrite for bool {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        if *ty == Ty::Bool { out.plain(self) } else { none_of(self, ty) }
    }
}

macro_rules! floats {
    ($($ty:ty: $bits:literal),*) => {$(
        impl ChWrite for $ty {
            fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                match *ty {
                    Ty::Float($bits) => {}
                    // A BFloat16 is the first half of a Float32's bits, to which ClickHouse would cut one with more.
                    Ty::Float(16) if self.is_nan() || (*self as f32).to_bits() & 0xffff == 0 && f64::from(*self as f32) == f64::from(*self) => {}
                    Ty::Float(16) => return Err(format!("{self} is no BFloat16, which would cut it: declare the parameter Float32, and cast it in the statement").into()),
                    _ => return none_of(self, ty),
                }
                if self.is_nan() { out.plain("nan") } else { out.plain(format_args!("{self:?}")) }
            }
        }
    )*};
}
floats!(f32: 32, f64: 64);

impl ChWrite for str {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        match ty {
            Ty::String => out.string(self),
            Ty::Enum { labels, .. } if labels.iter().any(|(_, label)| label == self) => out.string(self),
            Ty::Enum { labels, .. } => Err(format!("{self:?} is none of {}", labels.iter().map(|(_, label)| format!("{label:?}")).collect::<Vec<_>>().join(", ")).into()),
            Ty::Decimal { precision, scale } => {
                let digits = plain(self, 76)?;
                crate::fit::digits(&digits, *precision, *scale as i32).map_err(|why| format!("it {why}"))?;
                out.plain(&digits)
            }
            Ty::Date { .. } => {
                let parts = What::Date.parts(self, false)?;
                write_date(parts.date.map_or(0, |date| moment::days(date) - DAY_1970), parts.iso("", 0), ty, out)
            }
            Ty::Instant { .. } => {
                let parts = What::Instant.parts(self, false)?;
                let seconds = parts.date.map_or(0, |date| moment::days(date) - DAY_1970) * 86_400 + parts.micros() / 1_000_000;
                write_instant((seconds, parts.clock.map_or(0, |clock| clock.3)), self, ty, out)
            }
            _ => none_of(self, ty),
        }
    }
}

impl ChWrite for &str {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        (**self).write(ty, out)
    }
}

impl ChWrite for String {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        self.as_str().write(ty, out)
    }
}

impl<T: crate::Enum> ChWrite for T {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        self.label().write(ty, out)
    }
}

impl<const N: usize> ChWrite for [u8; N] {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        if *ty != Ty::Fixed(N) {
            return none_of(self, ty);
        }
        // Each byte past ASCII by its number, since the parameter's text is UTF-8.
        let text = |out: &mut Text| {
            for byte in self {
                match byte {
                    b' '..=b'~' if !matches!(byte, b'\\' | b'\'') => out.out.push(char::from(*byte)),
                    byte => out.plain(format_args!("\\x{byte:02X}"))?,
                }
            }
            Ok(())
        };
        if !out.inside {
            return text(out);
        }
        out.out.push('\'');
        text(out)?;
        out.out.push('\'');
        Ok(())
    }
}

macro_rules! quoted {
    ($($(#[$on:meta])* $ty:ty: $of:ident),*) => {$(
        $(#[$on])*
        impl ChWrite for $ty {
            fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                if *ty == Ty::$of { out.quoted(self) } else { none_of(self, ty) }
            }
        }
    )*};
}
quoted!(Ipv4Addr: Ipv4, Ipv6Addr: Ipv6, #[cfg(feature = "uuid")] ::uuid::Uuid: Uuid);

impl<T: ChWrite> ChWrite for Option<T> {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        match (self, ty) {
            (Some(value), Ty::Nullable(of)) => value.write(of, out),
            (None, Ty::Nullable(_)) => {
                out.null();
                Ok(())
            }
            (Some(value), ty) => value.write(ty, out),
            (None, _) => Err("it is None, and its type has no NULL".into()),
        }
    }
}

impl<T: ChWrite> ChWrite for [T] {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        let (open, close, of) = match ty {
            Ty::Array(of) => ('[', ']', of),
            Ty::Map(of) => ('{', '}', of),
            _ => return Err(format!("a list is no value of its type ({ty:?})").into()),
        };
        out.list(open, close, self.len(), |out, i| self[i].write(of, out).map_err(|why| format!("element {}: {why}", i + 1).into()))
    }
}

impl<T: ChWrite> ChWrite for Vec<T> {
    fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
        self.as_slice().write(ty, out)
    }
}

// --- Tuples -------------------------------------------------------------------------------------------------

/// A tuple with no names, and a map's entry, which is its key and its value.
macro_rules! tuples {
    ($($($t:ident $i:tt),+;)*) => {$(
        impl<$($t: ChRead),+> ChRead for ($($t,)+) {
            fn takes(ty: &Ty) -> bool {
                let of = match ty {
                    Ty::Tuple(members) => members.iter().map(|(_, ty)| ty).collect(),
                    Ty::Entry(of) => vec![&of.0, &of.1],
                    _ => return false,
                };
                of.len() == [$($i),+].len() && $($t::takes(of[$i]))&&+
            }
            fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
                Ok(($($t::read(element(ty, $i)?, input)?,)+))
            }
        }

        impl<$($t: ChWrite),+> ChWrite for ($($t,)+) {
            fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                let values: &[&dyn ChWrite] = &[$(&self.$i),+];
                match ty {
                    Ty::Tuple(members) if members.len() == values.len() => out.list('(', ')', values.len(), |out, i| values[i].write(&members[i].1, out).map_err(|why| format!("element {}: {why}", i + 1).into())),
                    Ty::Entry(of) if values.len() == 2 => {
                        values[0].write(&of.0, out).map_err(|why| format!("its key: {why}"))?;
                        out.out.push(':');
                        values[1].write(&of.1, out).map_err(|why| format!("its value: {why}").into())
                    }
                    _ => Err(format!("a tuple of {} is no value of its type ({ty:?})", values.len()).into()),
                }
            }
        }
    )*};
}
tuples! {
    A 0;
    A 0, B 1;
    A 0, B 1, C 2;
    A 0, B 1, C 2, D 3;
    A 0, B 1, C 2, D 3, E 4;
    A 0, B 1, C 2, D 3, E 4, F 5;
    A 0, B 1, C 2, D 3, E 4, F 5, G 6;
    A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7;
    A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8;
    A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9;
    A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10;
    A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11;
}

fn element(ty: &Ty, at: usize) -> Read<&Ty> {
    match (ty, at) {
        (Ty::Tuple(members), at) if at < members.len() => Ok(&members[at].1),
        (Ty::Entry(of), 0) => Ok(&of.0),
        (Ty::Entry(of), 1) => Ok(&of.1),
        _ => mistaken(ty),
    }
}

/// A field of a struct, or a column of a row: its name, and which types it is read from.
#[doc(hidden)]
pub type Field = (&'static str, fn(&Ty) -> bool);

/// The members of a tuple or the columns of a row in the server's order, each with the field it is read into.
#[doc(hidden)]
pub struct Members<'t, 'i, 'b> {
    fields: &'static [Field],
    of: &'t [(String, Ty)],
    /// The place of each among `fields`, where it is known already.
    places: Option<&'t [usize]>,
    /// How many have been read.
    at: usize,
    input: &'i mut Input<'b>,
}

impl Members<'_, '_, '_> {
    /// The place of the field the next member is read into, or one past them all where no field is.
    pub fn next(&mut self) -> Option<usize> {
        let (name, _) = self.of.get(self.at)?;
        let place = self.places.map_or_else(|| place(self.fields, self.of, self.at, name).unwrap_or(usize::MAX), |places| places[self.at]);
        self.at += 1;
        Some(place)
    }

    pub fn value<T: ChRead>(&mut self) -> Read<Option<T>> {
        T::read(&self.of[self.at - 1].1, self.input).map(Some)
    }

    pub fn pass(&mut self) -> Read<()> {
        self.input.pass(&self.of[self.at - 1].1)
    }

    pub fn held<T>(&self, value: Option<T>, at: usize) -> Read<T> {
        value.map_or_else(|| wrong(format!("it has no {}", self.fields[at].0)), Ok)
    }
}

/// The place of a tuple's member among `fields`: by its name, or its own place in a tuple with no names.
fn place(fields: &[Field], members: &[(String, Ty)], at: usize, name: &str) -> Option<usize> {
    if fields.get(at).is_some_and(|(field, _)| *field == name) || members.iter().all(|(name, _)| name.is_empty()) {
        return Some(at);
    }
    fields.iter().position(|(field, _)| *field == name)
}

/// Whether a tuple of the type `ty` is read into a struct of `fields`.
#[doc(hidden)]
pub fn takes(ty: &Ty, fields: &[Field]) -> bool {
    let Ty::Tuple(members) = ty else { return false };
    members.len() == fields.len() && members.iter().enumerate().all(|(at, (name, ty))| place(fields, members, at, name).is_some_and(|field| fields[field].1(ty)))
}

/// Reads a tuple into a struct of `fields`.
#[doc(hidden)]
pub fn read<T>(ty: &Ty, input: &mut Input<'_>, fields: &'static [Field], read: fn(&mut Members<'_, '_, '_>) -> Read<T>) -> Read<T> {
    let Ty::Tuple(of) = ty else { return mistaken(ty) };
    read(&mut Members { fields, of, places: None, at: 0, input })
}

/// Writes a struct's fields as a tuple.
#[doc(hidden)]
pub fn write(ty: &Ty, fields: &[(&str, &dyn ChWrite)], out: &mut Text) -> Checked {
    let Ty::Tuple(members) = ty else { return Err(format!("a struct is no value of its type ({ty:?})").into()) };
    out.list('(', ')', members.len(), |out, i| {
        let (name, ty) = &members[i];
        let (_, value) = fields.iter().find(|(field, _)| field == name).ok_or_else(|| format!("it has no {name}"))?;
        value.write(ty, out).map_err(|why| format!("{name}: {why}").into())
    })
}

/// Which of an enum's variants a value of a Variant is, with the value's type. `members` are the variants, each by
/// its type's name and which types it is read from.
#[doc(hidden)]
pub fn variant<'t>(ty: &'t Ty, input: &mut Input<'_>, members: &[Field]) -> Read<(usize, &'t Ty)> {
    let Ty::Variant(of) = ty else { return alone(ty, members).map_or_else(|| mistaken(ty), |at| Ok((at, ty))) };
    let which = of.get(usize::from(input.byte()?)).ok_or_else(other_member)?;
    member(which, members).map_or_else(|| Err(other_member()), |at| Ok((at, &which.1)))
}

/// The variant read from one of a Variant's types: the one of its name, or the only one that takes it.
fn member((name, ty): &(String, Ty), members: &[Field]) -> Option<usize> {
    members.iter().position(|(member, _)| member == name).or_else(|| alone(ty, members))
}

/// The one of `members` that is read from `ty`.
fn alone(ty: &Ty, members: &[Field]) -> Option<usize> {
    let mut found = members.iter().enumerate().filter(|(_, (_, takes))| takes(ty)).map(|(at, _)| at);
    found.next().filter(|_| found.next().is_none())
}

/// Whether a Variant, or one of its types alone, is read into an enum of `members`.
#[doc(hidden)]
pub fn takes_variant(ty: &Ty, members: &[Field]) -> bool {
    match ty {
        Ty::Variant(of) => of.iter().all(|which| member(which, members).is_some_and(|at| members[at].1(&which.1))),
        ty => alone(ty, members).is_some(),
    }
}

// --- Dates and times ----------------------------------------------------------------------------------------

/// 1970-01-01, as its days from 0001-01-01.
const DAY_1970: i64 = 719_162;

/// The seconds from 1970, and the nanoseconds past them, of an instant.
fn instant(ty: &Ty, input: &mut Input<'_>) -> Read<(i64, u32)> {
    let Ty::Instant { digits, .. } = *ty else { return mistaken(ty) };
    let Some(digits) = digits else { return Ok((u32::from_le_bytes(input.bytes()?).into(), 0)) };
    let (ticks, second) = (i64::from_le_bytes(input.bytes()?), 10i64.pow(digits));
    Ok((ticks.div_euclid(second), ticks.rem_euclid(second) as u32 * 10u32.pow(9 - digits)))
}

/// The days from 1970 of a date.
fn days(ty: &Ty, input: &mut Input<'_>) -> Read<i32> {
    match ty {
        Ty::Date { wide: true } => input.bytes().map(i32::from_le_bytes),
        Ty::Date { wide: false } => input.bytes().map(|bytes| u16::from_le_bytes(bytes).into()),
        _ => mistaken(ty),
    }
}

/// The range of dates and times that every server since 25.11 reads as they are written. A later one holds more
/// in a `Date32` and a `DateTime64`, and an earlier one would read those as others.
const EVERY_SERVERS: &str = "from 1900 to 2299, which every ClickHouse since 25.11 reads as written";
const YEARS: std::ops::RangeInclusive<i64> = -25_567..=120_529;

/// Writes the date `days` from 1970.
fn write_date(days: i64, text: impl fmt::Display, ty: &Ty, out: &mut Text) -> Checked {
    match ty {
        Ty::Date { wide: false } if !(0..=65_535).contains(&days) => Err(format!("{text} is no Date, which holds 1970-01-01 to 2149-06-06").into()),
        Ty::Date { wide: true } if !YEARS.contains(&days) => Err(format!("{text} is no date {EVERY_SERVERS}").into()),
        Ty::Date { .. } => out.quoted(text),
        _ => Err(format!("a date is no value of its type ({ty:?})").into()),
    }
}

/// Writes an instant as its seconds from 1970, which no time zone changes, cut to the digits its type keeps.
fn write_instant((seconds, nanos): (i64, u32), text: impl fmt::Display, ty: &Ty, out: &mut Text) -> Checked {
    let Ty::Instant { digits, utc } = *ty else { return Err(format!("an instant is no value of its type ({ty:?})").into()) };
    // Ten digits, since ClickHouse may read fewer as a date.
    let Some(digits) = digits else {
        return if u32::try_from(seconds).is_ok() { out.quoted(format_args!("{seconds:010}")) } else { Err(format!("{text} is no DateTime, which holds 1970-01-01T00:00:00Z to 2106-02-07T06:28:15Z").into()) };
    };
    let second = 10i64.pow(digits);
    let ticks = i64::from(nanos.min(999_999_999) / 10u32.pow(9 - digits));
    if !YEARS.contains(&seconds.div_euclid(86_400)) {
        return Err(format!("{text} is no time {EVERY_SERVERS}").into());
    }
    if seconds.checked_mul(second).and_then(|whole| whole.checked_add(ticks)).is_none() {
        return Err(format!("{text} is no DateTime64({digits}), which holds the years 1678 to 2261").into());
    }
    let fraction = |ticks: i64| if digits == 0 { String::new() } else { format!(".{ticks:0width$}", width = digits as usize) };
    match (seconds, ticks) {
        (0.., _) => out.quoted(format_args!("{seconds:010}{}", fraction(ticks))),
        (_, 0) => out.quoted(format_args!("-{:010}{}", -seconds, fraction(0))),
        // ClickHouse loses the sign of a number whose whole part is 0. A date and a time it reads in the type's zone.
        (-1, _) if utc => out.quoted(format_args!("1969-12-31 23:59:59{}", fraction(ticks))),
        (-1, _) => Err(format!("{text} is in the second before 1970, which ClickHouse reads as written only where the type names UTC, as DateTime64({digits}, 'UTC')").into()),
        _ => out.quoted(format_args!("-{:010}{}", -(seconds + 1), fraction(second - ticks))),
    }
}

#[cfg(any(feature = "chrono", feature = "_time"))]
macro_rules! times {
    ($($ty:ty: |$v:ident, $own:ident| $of:ident($made:expr), $write:ident($parts:expr);)*) => {$(
        impl ChRead for $ty {
            fn takes(ty: &Ty) -> bool {
                matches!(ty, taken!($of))
            }
            fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
                let $v = $of(ty, input)?;
                $made.map_or_else(|| wrong("the value is out of its Rust type's range: read the column as text (`toString(x)`) to keep it"), Ok)
            }
        }

        impl ChWrite for $ty {
            fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                let $own = self;
                $write($parts, $own, ty, out)
            }
        }
    )*};
}
#[cfg(any(feature = "chrono", feature = "_time"))]
macro_rules! taken {
    (days) => { Ty::Date { .. } };
    (instant) => { Ty::Instant { .. } };
}

#[cfg(feature = "chrono")]
mod with_chrono {
    use super::*;
    use ::chrono::{DateTime, Datelike, NaiveDate, Utc};

    /// 1970-01-01, as the days chrono counts from the year 1.
    const DAY_1970: i32 = 719_163;

    times! {
        NaiveDate: |v, date| days(v.checked_add(DAY_1970).and_then(NaiveDate::from_num_days_from_ce_opt)), write_date(i64::from(date.num_days_from_ce() - DAY_1970));
        DateTime<Utc>: |v, at| instant(DateTime::from_timestamp(v.0, v.1)), write_instant((at.timestamp(), at.timestamp_subsec_nanos()));
    }
}

#[cfg(feature = "_time")]
mod with_time {
    use super::*;
    use ::time::{Date, Duration, OffsetDateTime};

    /// 1970-01-01, by its Julian day.
    const DAY_1970: i32 = 2_440_588;

    times! {
        Date: |v, date| days(v.checked_add(DAY_1970).and_then(|day| Date::from_julian_day(day).ok())), write_date(i64::from(date.to_julian_day() - DAY_1970));
        OffsetDateTime: |v, at| instant(OffsetDateTime::from_unix_timestamp(v.0).ok().and_then(|at| at.checked_add(Duration::nanoseconds(v.1.into())))), write_instant((at.unix_timestamp(), at.nanosecond()));
    }
}

/// jiff's values, each as the `time` value of its meaning.
#[cfg(feature = "jiff")]
mod with_jiff {
    use super::*;
    use crate::jiff_codec::ViaTime;

    macro_rules! via_time {
        ($($ty:ty),*) => {$(
            impl ChRead for $ty {
                fn takes(ty: &Ty) -> bool {
                    <Self as ViaTime>::Time::takes(ty)
                }
                fn read(ty: &Ty, input: &mut Input<'_>) -> Read<Self> {
                    Self::from_time(<Self as ViaTime>::Time::read(ty, input)?).or_else(|_| wrong("the value is out of jiff's range: read the column as text (`toString(x)`) to keep it"))
                }
            }

            impl ChWrite for $ty {
                fn write(&self, ty: &Ty, out: &mut Text) -> Checked {
                    self.to_time()?.write(ty, out)
                }
            }
        )*};
    }
    via_time!(::jiff::civil::Date, ::jiff::Timestamp);
}

// --- Running a statement ------------------------------------------------------------------------------------

/// A parameter: its name in the statement, and the text of its value.
#[doc(hidden)]
pub struct Arg {
    name: &'static str,
    /// Its place among the statement's values, where the statement names it by that.
    place: Option<usize>,
    text: std::result::Result<String, BoxError>,
}

impl Arg {
    /// `value` as the text of the type the statement writes for it, `{name:Type}`.
    pub fn new<T: ChWrite + ?Sized>(name: &'static str, ty: &str, value: &T) -> Self {
        let write = || {
            let ty = Ty::parse(ty).ok_or_else(|| format!("{ty} is no type Reylo writes a value of"))?;
            let mut text = Text::default();
            value.write(&ty, &mut text)?;
            Ok(text.out)
        };
        Arg { name, place: None, text: write() }
    }

    /// The parameter as a clause's statement names it, `{reylo_3:Type}` for its third value.
    pub(crate) fn numbered(self, place: usize) -> Self {
        Arg { place: Some(place), ..self }
    }
}

/// A statement as it is sent.
#[doc(hidden)]
pub struct Sent {
    pub sql: Cow<'static, str>,
    pub args: Vec<Arg>,
}

impl Sent {
    pub fn new(sql: &'static str, args: Vec<Arg>) -> Self {
        Sent { sql: sql.into(), args }
    }

    fn on(self, db: &Client) -> Result<::clickhouse::query::Query> {
        self.args.into_iter().try_fold(db.query_raw(&self.sql), |query, Arg { name, place, text }| {
            let text = text.map_err(|source| Error::Parameter { name: name.into(), source })?;
            let sent = place.map_or_else(|| format!("param_{name}"), |place| format!("param_reylo_{place}"));
            // The crate would write a value of its own as text ClickHouse reads differently, and sends this as it is.
            Ok(query.with_setting(sent, text))
        })
    }
}

/// A row, as the query's own.
pub(crate) type Decode<T> = fn(&mut Members<'_, '_, '_>) -> Read<T>;

/// What ClickHouse writes before and after the error of a statement that fails with rows on their way:
/// `\r\n__exception__\r\n<tag>\r\n<message><its length> <tag>\r\n__exception__\r\n`, the tag 16 letters.
const FAILED: &[u8] = b"\r\n__exception__\r\n";
const TAG: usize = 16;

/// Where `bytes` may hold such an error, or the start of one, which more bytes may finish: their end for neither.
fn sound(bytes: &[u8]) -> usize {
    let begins = |at: &usize| bytes[*at] == b'\r' && (bytes[*at..].starts_with(FAILED) || FAILED.starts_with(&bytes[*at..]));
    // The compiler checks a whole block at once, and few hold the byte.
    let blocks = bytes.chunks(64).enumerate().filter(|(_, block)| block.iter().fold(false, |has, byte| has | (*byte == b'\r')));
    blocks.flat_map(|(i, block)| i * 64..i * 64 + block.len()).find(begins).unwrap_or(bytes.len())
}

/// The error a whole result ends with, and where it starts.
fn failure(bytes: &[u8]) -> Option<(usize, String)> {
    let rest = bytes.strip_suffix(FAILED)?;
    let (rest, tag) = rest.split_at(rest.len().checked_sub(TAG)?);
    let rest = rest.strip_suffix(b" ")?;
    let digits = rest.iter().rev().take_while(|byte| byte.is_ascii_digit()).count();
    let (rest, length) = rest.split_at(rest.len() - digits);
    let (rest, message) = rest.split_at(rest.len().checked_sub(std::str::from_utf8(length).ok()?.parse().ok()?)?);
    let start = rest.strip_suffix(b"\r\n")?.strip_suffix(tag)?.strip_suffix(FAILED)?.len();
    Some((start, String::from_utf8_lossy(message).trim().into()))
}

/// The error in a result that was cut off, whose end may be missing.
fn cut_off(bytes: &[u8]) -> Option<String> {
    let from = sound(bytes);
    failure(bytes).map(|(_, message)| message).or_else(|| {
        let (tag, message) = bytes[from..].strip_prefix(FAILED)?.split_at_checked(TAG)?;
        let message = message.strip_prefix(b"\r\n").filter(|_| tag.iter().all(u8::is_ascii_lowercase))?;
        Some(format!("{}…", String::from_utf8_lossy(message).trim()))
    })
}

fn failed(message: String) -> Error {
    Error::ClickHouse(::clickhouse::error::Error::BadResponse(message))
}

/// The rows of a statement that is running.
struct Rows {
    cursor: BytesCursor,
    /// What has arrived, and how much of it is read.
    bytes: Vec<u8>,
    read: usize,
    /// How much of it is the result's, before what may be the server's error.
    sound: usize,
    ended: bool,
    failed: Option<String>,
    fields: &'static [Field],
    /// The result's columns, and the place of each among `fields`, past them all for one the statement didn't
    /// have when it was typed.
    columns: Vec<(String, Ty)>,
    places: Vec<usize>,
}

impl Rows {
    fn start(db: &Client, sent: Sent, fields: &'static [Field]) -> Result<Rows> {
        let cursor = sent.on(db)?.fetch_bytes("RowBinaryWithNamesAndTypes")?;
        Ok(Rows { cursor, bytes: Vec::new(), read: 0, sound: 0, ended: false, failed: None, fields, columns: Vec::new(), places: Vec::new() })
    }

    /// Waits for as many bytes again as are here and not read, so that a long row is read again only as often as
    /// it doubles.
    async fn more(&mut self) -> Result<()> {
        self.bytes.drain(..self.read);
        self.read = 0;
        let wanted = self.bytes.len() * 2 + 1;
        while self.bytes.len() < wanted && !self.ended {
            match self.cursor.next().await {
                Ok(Some(chunk)) => self.bytes.extend_from_slice(&chunk),
                Ok(None) => self.ended = true,
                // The server breaks off a result it can't finish, and the crate finds its error only where one read of
                // the network holds all of it.
                Err(e) => return Err(cut_off(&self.bytes).map_or_else(|| e.into(), failed)),
            }
        }
        let error = failure(&self.bytes).filter(|_| self.ended);
        self.sound = error.as_ref().map_or_else(|| if self.ended { self.bytes.len() } else { sound(&self.bytes) }, |(at, _)| *at);
        self.failed = error.map(|(_, message)| message);
        Ok(())
    }

    /// What `read` reads next, which waits for all of its bytes, or none at the end of the result.
    async fn next_of<T>(&mut self, read: impl Fn(&Self, &mut Input<'_>) -> std::result::Result<T, (Stop, Option<usize>)>) -> Result<Option<T>> {
        loop {
            if self.read < self.sound {
                let mut input = Input(&self.bytes[self.read..self.sound]);
                match read(self, &mut input) {
                    Ok(value) => {
                        self.read = self.sound - input.0.len();
                        return Ok(Some(value));
                    }
                    Err((Stop::Short, _)) if !self.ended => {}
                    Err((Stop::Short, _)) => return Err(self.failed.take().map_or_else(|| decoding("the result ended inside a row: the connection closed, or the statement failed"), failed)),
                    Err((Stop::Wrong(why), Some(at))) => return Err(column(&self.columns[at].0, why)),
                    Err((Stop::Wrong(why), None)) => return Err(decoding(why)),
                }
            } else if self.ended {
                return self.failed.take().map_or(Ok(None), |message| Err(failed(message)));
            }
            self.more().await?;
        }
    }

    /// Reads the result's columns, and finds each of the statement's among them.
    async fn header(&mut self) -> Result<()> {
        let read = |_: &Self, input: &mut Input<'_>| {
            let names = |input: &mut Input<'_>| {
                let count = input.length()?;
                let names = (0..count).map(|_| input.text().map(String::from)).collect::<Read<Vec<_>>>()?;
                let types = (0..count).map(|_| input.length().and_then(|length| input.take(length)).map(|name| String::from_utf8_lossy(name).into_owned())).collect::<Read<Vec<_>>>()?;
                Ok(names.into_iter().zip(types).collect::<Vec<_>>())
            };
            names(input).map_err(|stop| (stop, None))
        };
        let Some(columns) = self.next_of(read).await? else { return Ok(()) };
        for (name, _) in self.fields {
            match columns.iter().filter(|(found, _)| found == name).count() {
                1 => {}
                0 => return Err(column(name, "this server's result has no column of this name")),
                _ => return Err(column(name, "this server returns two columns of this name: list the columns in place of `*`, or give one another name with `as`")),
            }
        }
        for (name, text) in columns {
            let field = self.fields.iter().position(|(field, _)| *field == name);
            // Of two tables' columns of one name, `select *` gives the first its name, and the other its table's too.
            let bare = name.rsplit_once('.').map(|(_, bare)| bare).filter(|_| field.is_none());
            if let Some((own, _)) = self.fields.iter().find(|(field, _)| Some(*field) == bare) {
                return Err(column(own, format!("this server's result has a {name} beside it, which it hadn't when the query was typed, so it may be another table's: build again on this server's schema")));
            }
            let Some(ty) = Ty::parse(&text) else { return Err(column(&name, format!("its type has no name Reylo reads ({text:?}): leave the setting output_format_binary_encode_types_in_binary_format off"))) };
            if field.is_some_and(|at| !self.fields[at].1(&ty)) {
                return Err(column(&name, format!("its type on this server is {text}, and was another when the query was typed: build again on this server's schema, and write a setting that changes a type, as join_use_nulls, in the statement's own SETTINGS")));
            }
            self.columns.push((name, ty));
            self.places.push(field.unwrap_or(usize::MAX));
        }
        Ok(())
    }

    async fn next<T>(&mut self, decode: Decode<T>) -> Result<Option<T>> {
        if self.columns.is_empty() {
            self.header().await?;
        }
        self.next_of(|rows, input| {
            let mut members = Members { fields: rows.fields, of: &rows.columns, places: Some(&rows.places), at: 0, input };
            decode(&mut members).map_err(|stop| (stop, members.at.checked_sub(1)))
        })
        .await
    }
}

/// The statement's one row.
#[doc(hidden)]
pub async fn exactly_one<T>(db: &Client, sent: Sent, fields: &'static [Field], decode: Decode<T>) -> Result<T> {
    at_most_one(db, sent, fields, decode).await?.ok_or(Error::RowNotFound)
}

/// The statement's row if it returned one; a second is an [`UnexpectedRow`].
#[doc(hidden)]
pub async fn at_most_one<T>(db: &Client, sent: Sent, fields: &'static [Field], decode: Decode<T>) -> Result<Option<T>> {
    let sql = if let Cow::Borrowed(sql) = sent.sql { sql } else { "" };
    let mut rows = Rows::start(db, sent, fields)?;
    let first = rows.next(decode).await?;
    if first.is_some() && rows.next(decode).await?.is_some() {
        return Err(Error::UnexpectedRow(UnexpectedRow { sql }));
    }
    Ok(first)
}

/// Every row the statement returned.
#[doc(hidden)]
pub async fn many<T>(db: &Client, sent: Sent, fields: &'static [Field], decode: Decode<T>) -> Result<Vec<T>> {
    let (mut rows, mut out) = (Rows::start(db, sent, fields)?, Vec::new());
    while let Some(row) = rows.next(decode).await? {
        out.push(row);
    }
    Ok(out)
}

/// Runs a statement that returns no rows. ClickHouse doesn't say how many it wrote.
#[doc(hidden)]
pub async fn none(db: &Client, sent: Sent) -> Result<()> {
    Ok(sent.on(db)?.execute().await?)
}

/// The statement's rows, each decoded as it arrives.
#[doc(hidden)]
pub fn stream<T: Send + 'static>(db: &Client, sent: Sent, fields: &'static [Field], decode: Decode<T>) -> BoxStream<'static, Result<T>> {
    let rows = Rows::start(db, sent, fields);
    Box::pin(futures_util::stream::try_unfold(Some(rows), move |rows| async move {
        let Some(rows) = rows else { return Ok(None) };
        let mut rows = rows?;
        Ok(rows.next(decode).await?.map(|row| (row, Some(Ok(rows)))))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text<T: ChWrite + ?Sized>(ty: &str, value: &T) -> std::result::Result<String, String> {
        Arg::new("p", ty, value).text.map_err(|why| why.to_string())
    }

    fn read<T: ChRead>(ty: &str, bytes: &[u8]) -> T {
        let ty = Ty::parse(ty).unwrap();
        assert!(T::takes(&ty), "{ty:?}");
        let mut input = Input(bytes);
        let value = T::read(&ty, &mut input).unwrap_or_else(|stop| panic!("{stop:?}"));
        let mut passed = Input(bytes);
        passed.pass(&ty).unwrap();
        assert_eq!((input.0.len(), passed.0.len()), (0, 0), "{ty:?}");
        value
    }

    #[test]
    fn a_types_name_is_read_whole() {
        let string = || Ty::String;
        for (name, ty) in [
            ("LowCardinality(Nullable(String))", Ty::Nullable(Box::new(string()))),
            ("SimpleAggregateFunction(sum, Decimal(38, 2))", Ty::Decimal { precision: 38, scale: 2 }),
            ("SimpleAggregateFunction(groupArrayArray(3), Array(String))", Ty::Array(Box::new(string()))),
            ("Enum8('it\\'s' = -1, 'a, b' = 2)", Ty::Enum { wide: false, labels: vec![(-1, "it's".into()), (2, "a, b".into())] }),
            ("Tuple(a String, `b c` Tuple(String))", Ty::Tuple(vec![("a".into(), string()), ("b c".into(), Ty::Tuple(vec![("".into(), string())]))])),
            ("Nested(a String)", Ty::Array(Box::new(Ty::Tuple(vec![("a".into(), string())])))),
            ("DateTime", Ty::Instant { digits: None, utc: false }),
            ("DateTime('Etc/UTC')", Ty::Instant { digits: None, utc: true }),
            ("DateTime64(9, 'America/New_York')", Ty::Instant { digits: Some(9), utc: false }),
            ("Map(String, UInt8)", Ty::Map(Box::new(Ty::Entry(Box::new((string(), Ty::Int { bits: 8, signed: false })))))),
            ("AggregateFunction(uniq, String)", Ty::Other),
            ("JSON(max_dynamic_paths=8, a.b UInt32)", Ty::Other),
        ] {
            assert_eq!(Ty::parse(name), Some(ty), "{name}");
        }
        for name in ["", "Array", "Array(String", "Array(String))", "Enum8('a')", "\u{1}"] {
            assert_eq!(Ty::parse(name), None, "{name}");
        }
    }

    #[test]
    fn each_value_is_its_bytes() {
        assert_eq!(read::<u64>("UInt64", &u64::MAX.to_le_bytes()), u64::MAX);
        assert_eq!((read::<i64>("Int8", &[0xff]), read::<i64>("UInt8", &[0xff]), read::<u8>("Bool", &[1])), (-1, 255, 1));
        assert_eq!((read::<u128>("UInt128", &[0xff; 16]), read::<i128>("Int128", &[0xff; 16])), (u128::MAX, -1));
        assert_eq!(read::<Int256>("Int256", &[0xff; 32]).to_string(), "-1");
        assert_eq!((read::<f32>("BFloat16", &[0xc0, 0x3f]), read::<f64>("Float32", &0.1f32.to_le_bytes())), (1.5, f64::from(0.1f32)));
        assert_eq!(read::<Vec<Option<String>>>("Array(Nullable(String))", &[3, 0, 2, b'a', b'b', 1, 0, 0]), [Some("ab".into()), None, Some(String::new())]);
        assert_eq!(read::<Vec<(String, u8)>>("Map(String, UInt8)", &[2, 1, b'a', 1, 1, b'a', 2]), [("a".into(), 1), ("a".into(), 2)]);
        assert_eq!(read::<[u8; 3]>("FixedString(3)", &[0, 0xff, b'a']), [0, 0xff, b'a']);
        assert_eq!(read::<Ipv4Addr>("IPv4", &[4, 3, 2, 1]), Ipv4Addr::new(1, 2, 3, 4));
        assert_eq!(read::<Option<u8>>("Nullable(Nothing)", &[1]), None);
        assert_eq!(read::<Vec<u8>>("Array(Nothing)", &[0]), [0u8; 0]);
    }

    #[test]
    fn a_field_takes_only_the_types_it_holds_every_value_of() {
        let takes = |ty: &str, field: fn(&Ty) -> bool| field(&Ty::parse(ty).unwrap());
        for (ty, field, taken) in [
            ("UInt32", i64::takes as fn(&Ty) -> bool, true),
            ("UInt64", i64::takes, false),
            ("Int8", u64::takes, false),
            ("Nullable(UInt8)", u8::takes, false),
            ("UInt8", Option::<u8>::takes, true),
            ("Float64", f32::takes, false),
            ("UInt32", f64::takes, true),
            ("Int64", f64::takes, false),
            ("FixedString(4)", String::takes, false),
            ("FixedString(4)", <[u8; 4]>::takes, true),
            ("Tuple(a UInt8, b String)", <(u8, String)>::takes, true),
            ("Tuple(UInt8)", <(u8, String)>::takes, false),
        ] {
            assert_eq!(takes(ty, field), taken, "{ty}");
        }
    }

    #[test]
    fn a_variants_value_is_of_the_variant_its_type_names() {
        let members: &[Field] = &[
            ("UInt64", u64::takes), ("UInt8", u8::takes), ("Array(UInt16)", Vec::<u16>::takes), ("Array(String)", Vec::<String>::takes), ("Array(UInt8)", Vec::<u8>::takes),
            ("DateTime", takes_time), ("DateTime64(3)", takes_time), ("Ring", takes_points), ("LineString", takes_points),
        ];
        fn takes_time(ty: &Ty) -> bool {
            matches!(ty, Ty::Instant { .. })
        }
        fn takes_points(ty: &Ty) -> bool {
            Vec::<(f64, f64)>::takes(ty)
        }
        // In the order the server lists them, which is their names'.
        let ty = Ty::parse("Variant(Array(String), Array(UInt16), Array(UInt8), DateTime('Asia/Tokyo'), DateTime64(3, 'UTC'), LineString, Ring, UInt64, UInt8)").unwrap();
        assert!(takes_variant(&ty, members));
        let of = |which: u8| variant(&ty, &mut Input(&[which]), members).unwrap().0;
        assert_eq!([0, 1, 2, 3, 4, 5, 6, 7, 8].map(of), [3, 2, 4, 5, 6, 8, 7, 0, 1]);
        assert!(variant(&ty, &mut Input(&[9]), members).is_err());
        // One type of it alone, as a branch that is folded away leaves.
        assert!(takes_variant(&Ty::parse("Array(String)").unwrap(), members) && !takes_variant(&Ty::String, members));
        // One since changed is the only variant that takes it, or none.
        assert!(takes_variant(&Ty::parse("Variant(Array(LowCardinality(String)))").unwrap(), members) && !takes_variant(&Ty::parse("Variant(DateTime64(6))").unwrap(), members));
    }

    #[test]
    fn a_type_is_named_as_the_engine_names_it() {
        for (server, own) in [
            ("Enum8('it\\'s' = 1, 'a\\nb' = 2)", "Enum8('it''s', 'a\\nb')"),
            ("DateTime('Europe/Paris')", "DateTime"),
            ("Map(String, Array(Nullable(Decimal(9, 2))))", "Map(String, Array(Nullable(Decimal(10, 2))))"),
            ("Tuple(a FixedString(3), b Tuple(UInt8, Date32))", "Tuple(a FixedString(3), b Tuple(UInt8, Date32))"),
            ("Variant(Ring, UInt8)", "Variant(Ring, UInt8)"),
            ("Tuple(Decimal(18, 4), Decimal(38, 0), Decimal(76, 3))", "Tuple(Decimal(19, 4), Decimal(39, 0), Decimal(76, 3))"),
        ] {
            assert_eq!(Ty::parse(server).unwrap().name(), own);
        }
    }

    #[test]
    fn an_enum_of_one_label_and_two_enums_are_text() {
        assert_eq!((read::<String>("Enum8('only' = 1)", &[1]), read::<Option<String>>("Nullable(Enum16('only' = -2))", &[0, 0xfe, 0xff])), ("only".into(), Some("only".into())));
        let either = "Variant(Enum16('a' = 1), Enum8('a' = 1))";
        assert_eq!([&[0, 1, 0][..], &[1, 1], &[255]].map(|bytes| read::<Option<String>>(either, bytes)), [Some("a".into()), Some("a".into()), None]);
    }

    #[test]
    fn a_servers_error_is_never_a_row() {
        let error = b"\r\n__exception__\r\nrnywyenlaeqynhmu\r\nCode: 395. DB::Exception: No.\n30 rnywyenlaeqynhmu\r\n__exception__\r\n";
        let whole = [b"rows\r".as_slice(), error].concat();
        assert_eq!(failure(&whole), Some((5, "Code: 395. DB::Exception: No.".into())));
        // Wherever the network breaks it, what came of it isn't read.
        for end in 0..=whole.len() {
            assert_eq!(sound(&whole[..end]), if end == 5 { 4 } else { end.min(5) }, "{end}");
        }
        assert_eq!((cut_off(&whole).as_deref(), cut_off(&whole[..47]).as_deref(), cut_off(b"rows\r\n__exce")), (Some("Code: 395. DB::Exception: No."), Some("Code: 3…"), None));
        // One whose rows never left the server.
        assert_eq!(said("\u{1}\u{1}n\u{5}UInt8\u{0}Code: 1\u{1}Code: 395. DB::Exception: No. Code: 1. DB::Exception"), "Code: 395. DB::Exception: No. Code: 1. DB::Exception");
        assert_eq!(said("Code: 516"), "Code: 516");
        // A text that holds the marker is the result's own, unless it ends the way an error does.
        let text = b"a\r\n__exception__\r\nrnywyenlaeqynhmu\r\nb";
        assert_eq!((sound(text), failure(text), failure(FAILED)), (1, None, None));
    }

    #[test]
    fn a_parameter_is_the_text_its_type_is_read_from() {
        assert_eq!(text("String", "it's\ta\\b\n"), Ok(r"it's\ta\\b\n".into()));
        assert_eq!(text("Array(String)", &["it's", "a\\b"][..]), Ok(r"['it\'s','a\\b']".into()));
        assert_eq!((text("Nullable(UInt8)", &None::<u8>), text("Array(Nullable(UInt8))", &vec![None, Some(1u8)])), (Ok("\\N".into()), Ok("[NULL,1]".into())));
        assert_eq!(text("Map(String, Array(UInt8))", &[("a".to_string(), vec![1u8, 2])][..]), Ok("{'a':[1,2]}".into()));
        assert_eq!(text("Array(Tuple(UInt8, String))", &vec![(1u8, "a")]), Ok("[(1,'a')]".into()));
        assert_eq!(text("FixedString(4)", b"a\xff'\0"), Ok(r"a\xFF\x27\x00".into()));
        assert_eq!((text("Float32", &0.1f32), text("Float64", &-0.0f64), text("Float64", &f64::INFINITY), text("Float64", &f64::NAN)), (Ok("0.1".into()), Ok("-0.0".into()), Ok("inf".into()), Ok("nan".into())));
        assert_eq!((text("BFloat16", &1.5f32), text("BFloat16", &0.1f32).is_err()), (Ok("1.5".into()), true));
        assert!(text("UInt8", &1u16).is_err() && text("UInt8", &None::<u8>).is_err());
    }

    #[cfg(any(feature = "chrono", feature = "_time"))]
    #[test]
    fn an_instant_is_its_seconds_from_1970_and_never_rounded_up() {
        let at = |ty: &str, seconds: i64, nanos: u32| {
            let mut out = Text::default();
            write_instant((seconds, nanos), "it", &Ty::parse(ty).unwrap(), &mut out).map(|()| out.out).map_err(|why| why.to_string())
        };
        assert_eq!(at("DateTime64(3)", 1_700_000_000, 999_999_999), Ok("1700000000.999".into()));
        assert_eq!(at("DateTime64(3)", -2, 300_000_000), Ok("-0000000001.700".into()));
        assert_eq!((at("DateTime64(0)", -5, 0), at("DateTime", 5, 1)), (Ok("-0000000005".into()), Ok("0000000005".into())));
        assert_eq!((at("DateTime64(3, 'UTC')", -1, 500_000_000), at("DateTime64(3)", -1, 500_000_000).is_err()), (Ok("1969-12-31 23:59:59.500".into()), true));
        assert!(at("DateTime", -1, 0).is_err() && at("DateTime", 1 << 32, 0).is_err());
        assert!(at("DateTime64(9)", 9_300_000_000, 0).is_err() && at("DateTime64(8)", 9_300_000_000, 0).is_ok());
        assert!(at("DateTime64(3)", -2_208_988_801, 0).is_err() && at("DateTime64(3)", 10_413_792_000, 0).is_err());
    }

    #[cfg(feature = "chrono")]
    #[test]
    fn dates_and_times_are_read_and_written_by_their_days_and_seconds() {
        use ::chrono::{DateTime, NaiveDate, Utc};
        assert_eq!(read::<NaiveDate>("Date32", &(-25_567i32).to_le_bytes()).to_string(), "1900-01-01");
        assert_eq!(read::<DateTime<Utc>>("DateTime64(3)", &(-1i64).to_le_bytes()).to_string(), "1969-12-31 23:59:59.999 UTC");
        let day = NaiveDate::from_ymd_opt(2299, 12, 31).unwrap();
        assert_eq!((text("Date32", &day), text("Array(Date32)", &vec![day]), text("Date", &day).is_err()), (Ok("2299-12-31".into()), Ok("['2299-12-31']".into()), true));
    }

    #[cfg(feature = "rust_decimal")]
    #[test]
    fn a_decimal_is_its_digits_or_refused() {
        use ::rust_decimal::Decimal;
        assert_eq!(read::<Decimal>("Decimal(9, 2)", &(-5i32).to_le_bytes()).to_string(), "-0.05");
        assert_eq!(text("Decimal(4, 2)", &Decimal::new(1250, 2)), Ok("12.50".into()));
        assert!(text("Decimal(4, 2)", &Decimal::new(12345, 3)).unwrap_err().contains("would be rounded"));
    }

    #[cfg(feature = "bigdecimal")]
    #[test]
    fn a_decimal_of_any_exponent_is_its_digits_or_refused() {
        let of = |digits: &str| text("Decimal(76, 2)", &digits.parse::<::bigdecimal::BigDecimal>().unwrap());
        assert_eq!((of("12e2"), of("-0.50")), (Ok("1200".into()), Ok("-0.5".into())));
        assert!(of("1e9223372036854775807").unwrap_err().contains("76 digits") && of("1e-9223372036854775807").unwrap_err().contains("76 digits"));
    }
}
