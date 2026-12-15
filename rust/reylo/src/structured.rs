//! Structured parameter wire encoding (`::row(…)` and `::rows(…)`).
//!
//! The engine rewrites a structured parameter into plain SQL that reads one JSON parameter
//! (`json_to_recordset($1::json)` / `jsonb_array_elements($1::jsonb)` on Postgres,
//! `JSON_TABLE(?, …)` on MySQL, `json_each(?)` on SQLite). [`JsonText`] binds that parameter as
//! UTF-8 JSON text on every database — avoiding a `jsonb` parse on Postgres when the statement
//! reads `json`, avoiding cloning the rows before serialization, and working on sqlx 0.8 without
//! turning on sqlx's `json` feature.
//!
//! Fields whose default `serde::Serialize` output differs from what the database's JSON reader
//! expects (or whose Rust type has no `Serialize` impl) serialize through [`pg_wire`],
//! [`mysql_wire`] or [`sqlite_wire`], which compose automatically over `Option<T>` and `Vec<T>`.

use crate::sqlx;
use crate::__private::ArgumentBuffer;
use serde::ser::SerializeSeq;
use serde::{Serialize, Serializer};
use std::fmt::Write as _;
use std::marker::PhantomData;

/// JSON text bound to a parameter the statement reads as JSON (`::row(…)` and `::rows(…)`).
#[doc(hidden)]
pub struct JsonText(Result<String, String>);

/// Serializes `value` into [`JsonText`] for binding as one JSON parameter.
#[doc(hidden)]
pub fn json_text<T: Serialize + ?Sized>(value: &T) -> JsonText {
    JsonText(serde_json::to_string(value).map_err(|e| e.to_string()))
}

impl<DB: sqlx::Database> sqlx::Type<DB> for JsonText
where
    str: sqlx::Type<DB>,
{
    fn type_info() -> DB::TypeInfo {
        <str as sqlx::Type<DB>>::type_info()
    }

    fn compatible(ty: &DB::TypeInfo) -> bool {
        <str as sqlx::Type<DB>>::compatible(ty)
    }
}

impl<'q, DB: sqlx::Database> sqlx::Encode<'q, DB> for JsonText
where
    String: sqlx::Encode<'q, DB>,
{
    fn encode(self, buf: &mut ArgumentBuffer<'q, DB>) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        match self.0 {
            Ok(text) => text.encode(buf),
            Err(err) => Err(err.into()),
        }
    }

    fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, DB>) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        match &self.0 {
            Ok(text) => text.encode_by_ref(buf),
            Err(err) => Err(err.clone().into()),
        }
    }
}

/// How a field of a `::row(…)` or `::rows(…)` struct is written inside the JSON parameter for a
/// dialect `M`. Composes automatically over `Option<T>` and `Vec<T>`.
#[doc(hidden)]
pub trait Wire<M> {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;
}

struct WireRef<'a, M, T: Wire<M>>(&'a T, PhantomData<M>);

impl<M, T: Wire<M>> Serialize for WireRef<'_, M, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_wire(serializer)
    }
}

impl<M, T: Wire<M>> Wire<M> for Option<T> {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Some(v) => v.serialize_wire(serializer),
            None => serializer.serialize_none(),
        }
    }
}

impl<M, T: Wire<M>> Wire<M> for Vec<T> {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for item in self {
            seq.serialize_element(&WireRef(item, PhantomData::<M>))?;
        }
        seq.end()
    }
}

#[doc(hidden)]
pub struct PgWire;
#[doc(hidden)]
pub struct MysqlWire;
#[doc(hidden)]
pub struct SqliteWire;

#[doc(hidden)]
pub fn pg_wire<T: Wire<PgWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    value.serialize_wire(serializer)
}

#[doc(hidden)]
pub fn mysql_wire<T: Wire<MysqlWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    value.serialize_wire(serializer)
}

#[doc(hidden)]
pub fn sqlite_wire<T: Wire<SqliteWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    value.serialize_wire(serializer)
}

/// Serializes a Postgres `json[]` / `jsonb[]` field inside a `::row(…)` / `::rows(…)` struct,
/// refusing any element whose serialized JSON is an array (Postgres's `json_to_recordset` reads a
/// JSON array inside an array member as another dimension of the SQL array).
#[doc(hidden)]
pub trait PgJsonArray {
    fn serialize_pg_json_array<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;
}

struct PgJsonArrayElem<'a, T: Serialize>(&'a T);

impl<T: Serialize> Serialize for PgJsonArrayElem<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let text = serde_json::to_string(self.0).map_err(serde::ser::Error::custom)?;
        if text.starts_with('[') {
            return Err(serde::ser::Error::custom(
                "a JSON array cannot be an element of a Postgres json[]/jsonb[] structured parameter member: Postgres reads it as another array dimension; wrap it in an object or pass a jsonb column",
            ));
        }
        serialize_raw(&text, serializer)
    }
}

impl<T: Serialize> PgJsonArray for Vec<T> {
    fn serialize_pg_json_array<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for item in self {
            seq.serialize_element(&PgJsonArrayElem(item))?;
        }
        seq.end()
    }
}

impl<T: PgJsonArray> PgJsonArray for Option<T> {
    fn serialize_pg_json_array<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Some(v) => v.serialize_pg_json_array(serializer),
            None => serializer.serialize_none(),
        }
    }
}

#[doc(hidden)]
pub fn pg_json_array_wire<T: PgJsonArray, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    value.serialize_pg_json_array(serializer)
}

fn hex_bytes(bytes: &[u8], prefix: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(prefix.len() + bytes.len() * 2);
    out.push_str(prefix);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn serialize_raw<S: Serializer>(json: &str, serializer: S) -> Result<S::Ok, S::Error> {
    let raw = serde_json::value::RawValue::from_string(json.to_string()).map_err(serde::ser::Error::custom)?;
    raw.serialize(serializer)
}

#[cfg(any(feature = "chrono", feature = "time"))]
fn push_time(out: &mut String, hour: u8, minute: u8, second: u8, nanosecond: u32) {
    let _ = write!(out, "{hour:02}:{minute:02}:{second:02}");
    if nanosecond != 0 {
        let frac = format!("{nanosecond:09}");
        out.push('.');
        out.push_str(frac.trim_end_matches('0'));
    }
}

#[cfg(any(feature = "chrono", feature = "time"))]
fn pg_date_text(year: i32, month: u8, day: u8) -> String {
    if year >= 1 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        let bc = 1i64 - i64::from(year);
        format!("{bc:04}-{month:02}-{day:02} BC")
    }
}

#[cfg(any(feature = "chrono", feature = "time"))]
fn pg_datetime_text(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8, nanosecond: u32, utc: bool) -> String {
    let mut out = String::with_capacity(32);
    let y = if year >= 1 { i64::from(year) } else { 1i64 - i64::from(year) };
    let _ = write!(out, "{y:04}-{month:02}-{day:02} ");
    push_time(&mut out, hour, minute, second, nanosecond);
    if utc {
        out.push_str("+00");
    }
    if year <= 0 {
        out.push_str(" BC");
    }
    out
}

#[cfg(any(feature = "chrono", feature = "time"))]
fn mysql_datetime_text(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8, nanosecond: u32, utc: bool) -> String {
    let mut out = String::with_capacity(32);
    let _ = write!(out, "{year:04}-{month:02}-{day:02} ");
    push_time(&mut out, hour, minute, second, nanosecond);
    if utc {
        // MySQL JSON_TABLE rejects a trailing `Z` with ERROR ON ERROR; `+00:00` converts to the session's zone.
        out.push_str("+00:00");
    }
    out
}

// --- Postgres wire impls -------------------------------------------------------------------------

impl Wire<PgWire> for Vec<u8> {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex_bytes(self, "\\x"))
    }
}

impl Wire<PgWire> for f32 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if v.is_nan() {
            serializer.serialize_str("NaN")
        } else if v.is_infinite() {
            serializer.serialize_str(if v.is_sign_positive() { "Infinity" } else { "-Infinity" })
        } else if v == 0.0 && v.is_sign_negative() {
            serializer.serialize_str("-0")
        } else {
            serializer.serialize_f32(v)
        }
    }
}

impl Wire<PgWire> for f64 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if v.is_nan() {
            serializer.serialize_str("NaN")
        } else if v.is_infinite() {
            serializer.serialize_str(if v.is_sign_positive() { "Infinity" } else { "-Infinity" })
        } else if v == 0.0 && v.is_sign_negative() {
            serializer.serialize_str("-0")
        } else {
            serializer.serialize_f64(v)
        }
    }
}

/// A `pgvector` `vector` (`&[f32]`) as its Postgres text `[1,2.5,-3]`, keeping `-0` and refusing
/// non-finite values.
#[doc(hidden)]
pub fn pg_f32_vector<S: Serializer>(values: &[f32], serializer: S) -> Result<S::Ok, S::Error> {
    let mut out = String::from("[");
    for (i, &v) in values.iter().enumerate() {
        if !v.is_finite() {
            return Err(serde::ser::Error::custom(format!("{v} is no pgvector element")));
        }
        if i > 0 {
            out.push(',');
        }
        if v == 0.0 && v.is_sign_negative() {
            out.push_str("-0");
        } else {
            let _ = write!(out, "{v}");
        }
    }
    out.push(']');
    serializer.serialize_str(&out)
}

/// A `pgvector` `halfvec` (`&[half::f16]`) as its Postgres text `[1,2.5,-3]`.
#[cfg(feature = "pgvector")]
#[doc(hidden)]
pub fn pg_f16_vector<S: Serializer>(values: &[half::f16], serializer: S) -> Result<S::Ok, S::Error> {
    let mut out = String::from("[");
    for (i, &h) in values.iter().enumerate() {
        let v = f32::from(h);
        if !v.is_finite() {
            return Err(serde::ser::Error::custom(format!("{v} is no pgvector halfvec element")));
        }
        if i > 0 {
            out.push(',');
        }
        if v == 0.0 && v.is_sign_negative() {
            out.push_str("-0");
        } else {
            let _ = write!(out, "{v}");
        }
    }
    out.push(']');
    serializer.serialize_str(&out)
}

#[cfg(feature = "rust_decimal")]
impl Wire<PgWire> for rust_decimal::Decimal {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(feature = "bigdecimal")]
impl Wire<PgWire> for bigdecimal::BigDecimal {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(feature = "chrono")]
mod pg_chrono {
    use super::*;
    use ::chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};

    impl Wire<PgWire> for NaiveDate {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_date_text(self.year(), self.month() as u8, self.day() as u8))
        }
    }

    impl Wire<PgWire> for NaiveTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::with_capacity(18);
            push_time(&mut out, self.hour() as u8, self.minute() as u8, self.second() as u8, self.nanosecond());
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for NaiveDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_datetime_text(self.year(), self.month() as u8, self.day() as u8, self.hour() as u8, self.minute() as u8, self.second() as u8, self.nanosecond(), false))
        }
    }

    impl Wire<PgWire> for DateTime<Utc> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_datetime_text(self.year(), self.month() as u8, self.day() as u8, self.hour() as u8, self.minute() as u8, self.second() as u8, self.nanosecond(), true))
        }
    }
}

#[cfg(feature = "time")]
mod pg_time {
    use super::*;
    use ::time::{Date, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

    impl Wire<PgWire> for Date {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_date_text(self.year(), self.month() as u8, self.day()))
        }
    }

    impl Wire<PgWire> for Time {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::with_capacity(18);
            push_time(&mut out, self.hour(), self.minute(), self.second(), self.nanosecond());
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PrimitiveDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let (d, t) = (self.date(), self.time());
            serializer.serialize_str(&pg_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), false))
        }
    }

    impl Wire<PgWire> for OffsetDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let u = self.to_offset(UtcOffset::UTC);
            let (d, t) = (u.date(), u.time());
            serializer.serialize_str(&pg_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), true))
        }
    }
}

#[cfg(feature = "postgres")]
mod pg_types {
    use super::*;
    use crate::sqlx::postgres::types::{Oid, PgBox, PgCircle, PgCube, PgHstore, PgInterval, PgLQuery, PgLSeg, PgLTree, PgLine, PgMoney, PgPath, PgPoint, PgPolygon, PgRange};
    use std::ops::Bound;

    fn push_pg_f64(out: &mut String, v: f64) {
        if v.is_nan() {
            out.push_str("NaN");
        } else if v.is_infinite() {
            out.push_str(if v.is_sign_positive() { "Infinity" } else { "-Infinity" });
        } else if v == 0.0 && v.is_sign_negative() {
            out.push_str("-0");
        } else {
            let _ = write!(out, "{v}");
        }
    }

    fn push_point(out: &mut String, x: f64, y: f64) {
        out.push('(');
        push_pg_f64(out, x);
        out.push(',');
        push_pg_f64(out, y);
        out.push(')');
    }

    fn push_hstore_quoted(out: &mut String, text: &str) {
        out.push('"');
        for c in text.chars() {
            if c == '"' || c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
    }

    impl Wire<PgWire> for PgInterval {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let abs = self.microseconds.unsigned_abs();
            // Explicit signs on every component ensure Postgres parses each part with its own sign
            // under every IntervalStyle (including `sql_standard`).
            let sign = if self.microseconds < 0 { "-" } else { "+" };
            let secs = abs / 1_000_000;
            let us = abs % 1_000_000;
            let hours = secs / 3600;
            let mins = (secs / 60) % 60;
            let sec = secs % 60;
            serializer.serialize_str(&format!("{:+} mons {:+} days {sign}{hours}:{mins:02}:{sec:02}.{us:06}", self.months, self.days))
        }
    }

    // Postgres's cash_in parses this text using the session's lc_monetary (matches lc_monetary = 'C').
    impl Wire<PgWire> for PgMoney {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let abs = self.0.unsigned_abs();
            let sign = if self.0 < 0 { "-" } else { "" };
            serializer.serialize_str(&format!("{sign}{}.{:02}", abs / 100, abs % 100))
        }
    }

    impl Wire<PgWire> for Oid {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_u32(self.0)
        }
    }

    impl Wire<PgWire> for PgHstore {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::new();
            for (i, (k, v)) in self.0.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                push_hstore_quoted(&mut out, k);
                out.push_str("=>");
                match v {
                    Some(v) => push_hstore_quoted(&mut out, v),
                    None => out.push_str("NULL"),
                }
            }
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PgPoint {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::new();
            push_point(&mut out, self.x, self.y);
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PgLine {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::from("{");
            push_pg_f64(&mut out, self.a);
            out.push(',');
            push_pg_f64(&mut out, self.b);
            out.push(',');
            push_pg_f64(&mut out, self.c);
            out.push('}');
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PgLSeg {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::from("[");
            push_point(&mut out, self.start_x, self.start_y);
            out.push(',');
            push_point(&mut out, self.end_x, self.end_y);
            out.push(']');
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PgBox {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::from("(");
            push_point(&mut out, self.upper_right_x, self.upper_right_y);
            out.push(',');
            push_point(&mut out, self.lower_left_x, self.lower_left_y);
            out.push(')');
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PgPath {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::from(if self.closed { "(" } else { "[" });
            for (i, p) in self.points.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_point(&mut out, p.x, p.y);
            }
            out.push(if self.closed { ')' } else { ']' });
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PgPolygon {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::from("(");
            for (i, p) in self.points.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_point(&mut out, p.x, p.y);
            }
            out.push(')');
            serializer.serialize_str(&out)
        }
    }

    impl Wire<PgWire> for PgCircle {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::from("<");
            push_point(&mut out, self.x, self.y);
            out.push(',');
            push_pg_f64(&mut out, self.radius);
            out.push('>');
            serializer.serialize_str(&out)
        }
    }

    #[cfg(feature = "ipnetwork")]
    impl Wire<PgWire> for crate::sqlx::types::ipnetwork::IpNetwork {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&self.to_string())
        }
    }

    #[cfg(feature = "ipnet")]
    impl Wire<PgWire> for crate::sqlx::types::ipnet::IpNet {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&self.to_string())
        }
    }

    #[cfg(feature = "bit-vec")]
    impl Wire<PgWire> for crate::sqlx::types::BitVec {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let bits: String = self.iter().map(|b| if b { '1' } else { '0' }).collect();
            serializer.serialize_str(&bits)
        }
    }

    impl Wire<PgWire> for PgLTree {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&self.to_string())
        }
    }

    impl Wire<PgWire> for PgLQuery {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&self.to_string())
        }
    }

    impl Wire<PgWire> for PgCube {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::new();
            let push_coords = |out: &mut String, xs: &[f64]| {
                out.push('(');
                for (i, &x) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    push_pg_f64(out, x);
                }
                out.push(')');
            };
            match self {
                PgCube::Point(x) => push_coords(&mut out, &[*x]),
                PgCube::ZeroVolume(xs) => push_coords(&mut out, xs),
                PgCube::OneDimensionInterval(a, b) => {
                    push_coords(&mut out, &[*a]);
                    out.push(',');
                    push_coords(&mut out, &[*b]);
                }
                PgCube::MultiDimension(pts) => {
                    for (i, p) in pts.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        push_coords(&mut out, p);
                    }
                }
            }
            serializer.serialize_str(&out)
        }
    }

    #[cfg(any(feature = "chrono", feature = "time"))]
    fn push_pg_offset(out: &mut String, east_secs: i32) {
        let sign = if east_secs < 0 { '-' } else { '+' };
        let abs = east_secs.unsigned_abs();
        let h = abs / 3600;
        let m = (abs / 60) % 60;
        let s = abs % 60;
        if s == 0 {
            let _ = write!(out, "{sign}{h:02}:{m:02}");
        } else {
            let _ = write!(out, "{sign}{h:02}:{m:02}:{s:02}");
        }
    }

    #[cfg(feature = "chrono")]
    impl Wire<PgWire> for crate::sqlx::postgres::types::PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use ::chrono::Timelike;
            let mut out = String::with_capacity(24);
            push_time(&mut out, self.time.hour() as u8, self.time.minute() as u8, self.time.second() as u8, self.time.nanosecond());
            push_pg_offset(&mut out, self.offset.local_minus_utc());
            serializer.serialize_str(&out)
        }
    }

    #[cfg(feature = "time")]
    impl Wire<PgWire> for crate::sqlx::postgres::types::PgTimeTz<::time::Time, ::time::UtcOffset> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::with_capacity(24);
            push_time(&mut out, self.time.hour(), self.time.minute(), self.time.second(), self.time.nanosecond());
            push_pg_offset(&mut out, self.offset.whole_seconds());
            serializer.serialize_str(&out)
        }
    }

    /// Formats a value as Postgres's text form for use inside a range literal (`[lb,ub)`),
    /// multirange literal (`{[1,3),[5,8)}`), or composite literal.
    #[doc(hidden)]
    pub trait PgRangeText {
        fn pg_range_text(&self) -> String;
    }

    impl PgRangeText for bool { fn pg_range_text(&self) -> String { self.to_string() } }
    impl PgRangeText for i8 { fn pg_range_text(&self) -> String { self.to_string() } }
    impl PgRangeText for i16 { fn pg_range_text(&self) -> String { self.to_string() } }
    impl PgRangeText for i32 { fn pg_range_text(&self) -> String { self.to_string() } }
    impl PgRangeText for i64 { fn pg_range_text(&self) -> String { self.to_string() } }
    impl PgRangeText for f32 {
        fn pg_range_text(&self) -> String {
            let mut out = String::new();
            push_pg_f64(&mut out, f64::from(*self));
            out
        }
    }
    impl PgRangeText for f64 {
        fn pg_range_text(&self) -> String {
            let mut out = String::new();
            push_pg_f64(&mut out, *self);
            out
        }
    }
    impl PgRangeText for String { fn pg_range_text(&self) -> String { self.clone() } }
    impl PgRangeText for Oid { fn pg_range_text(&self) -> String { self.0.to_string() } }
    impl PgRangeText for PgMoney {
        fn pg_range_text(&self) -> String {
            let abs = self.0.unsigned_abs();
            let sign = if self.0 < 0 { "-" } else { "" };
            format!("{sign}{}.{:02}", abs / 100, abs % 100)
        }
    }
    #[cfg(feature = "uuid")]
    impl PgRangeText for ::uuid::Uuid { fn pg_range_text(&self) -> String { self.to_string() } }
    #[cfg(feature = "ipnetwork")]
    impl PgRangeText for crate::sqlx::types::ipnetwork::IpNetwork { fn pg_range_text(&self) -> String { self.to_string() } }
    #[cfg(feature = "ipnet")]
    impl PgRangeText for crate::sqlx::types::ipnet::IpNet { fn pg_range_text(&self) -> String { self.to_string() } }
    #[cfg(feature = "mac_address")]
    impl PgRangeText for crate::sqlx::types::mac_address::MacAddress { fn pg_range_text(&self) -> String { self.to_string() } }
    #[cfg(feature = "chrono")]
    impl PgRangeText for crate::sqlx::postgres::types::PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset> {
        fn pg_range_text(&self) -> String {
            use ::chrono::Timelike;
            let mut out = String::with_capacity(24);
            push_time(&mut out, self.time.hour() as u8, self.time.minute() as u8, self.time.second() as u8, self.time.nanosecond());
            push_pg_offset(&mut out, self.offset.local_minus_utc());
            out
        }
    }
    #[cfg(feature = "time")]
    impl PgRangeText for crate::sqlx::postgres::types::PgTimeTz<::time::Time, ::time::UtcOffset> {
        fn pg_range_text(&self) -> String {
            let mut out = String::with_capacity(24);
            push_time(&mut out, self.time.hour(), self.time.minute(), self.time.second(), self.time.nanosecond());
            push_pg_offset(&mut out, self.offset.whole_seconds());
            out
        }
    }
    #[cfg(feature = "rust_decimal")]
    impl PgRangeText for rust_decimal::Decimal { fn pg_range_text(&self) -> String { self.to_string() } }
    #[cfg(feature = "bigdecimal")]
    impl PgRangeText for bigdecimal::BigDecimal { fn pg_range_text(&self) -> String { self.to_string() } }
    #[cfg(feature = "chrono")]
    impl PgRangeText for ::chrono::NaiveDate {
        fn pg_range_text(&self) -> String {
            use ::chrono::Datelike;
            pg_date_text(self.year(), self.month() as u8, self.day() as u8)
        }
    }
    #[cfg(feature = "chrono")]
    impl PgRangeText for ::chrono::NaiveDateTime {
        fn pg_range_text(&self) -> String {
            use ::chrono::{Datelike, Timelike};
            pg_datetime_text(self.year(), self.month() as u8, self.day() as u8, self.hour() as u8, self.minute() as u8, self.second() as u8, self.nanosecond(), false)
        }
    }
    #[cfg(feature = "chrono")]
    impl PgRangeText for ::chrono::DateTime<::chrono::Utc> {
        fn pg_range_text(&self) -> String {
            use ::chrono::{Datelike, Timelike};
            pg_datetime_text(self.year(), self.month() as u8, self.day() as u8, self.hour() as u8, self.minute() as u8, self.second() as u8, self.nanosecond(), true)
        }
    }
    #[cfg(feature = "time")]
    impl PgRangeText for ::time::Date {
        fn pg_range_text(&self) -> String {
            pg_date_text(self.year(), self.month() as u8, self.day())
        }
    }
    #[cfg(feature = "time")]
    impl PgRangeText for ::time::PrimitiveDateTime {
        fn pg_range_text(&self) -> String {
            let (d, t) = (self.date(), self.time());
            pg_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), false)
        }
    }
    #[cfg(feature = "time")]
    impl PgRangeText for ::time::OffsetDateTime {
        fn pg_range_text(&self) -> String {
            let u = self.to_offset(::time::UtcOffset::UTC);
            let (d, t) = (u.date(), u.time());
            pg_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), true)
        }
    }
    impl<T: crate::Enum> PgRangeText for T {
        fn pg_range_text(&self) -> String {
            T::label(*self).to_string()
        }
    }

    fn push_pg_range_bound(out: &mut String, text: &str) {
        let needs_quote = text.is_empty() || text.chars().any(|c| matches!(c, ',' | '(' | ')' | '[' | ']' | '"' | '\\' | ' '));
        if needs_quote {
            out.push('"');
            for c in text.chars() {
                if c == '"' || c == '\\' {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        } else {
            out.push_str(text);
        }
    }

    pub(crate) fn format_pg_range<T: PgRangeText>(range: &PgRange<T>) -> String {
        let mut out = String::new();
        match &range.start {
            Bound::Included(v) => {
                out.push('[');
                push_pg_range_bound(&mut out, &v.pg_range_text());
            }
            Bound::Excluded(v) => {
                out.push('(');
                push_pg_range_bound(&mut out, &v.pg_range_text());
            }
            Bound::Unbounded => out.push('('),
        }
        out.push(',');
        match &range.end {
            Bound::Included(v) => {
                push_pg_range_bound(&mut out, &v.pg_range_text());
                out.push(']');
            }
            Bound::Excluded(v) => {
                push_pg_range_bound(&mut out, &v.pg_range_text());
                out.push(')');
            }
            Bound::Unbounded => out.push(')'),
        }
        out
    }

    impl<T: PgRangeText> Wire<PgWire> for PgRange<T> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&format_pg_range(self))
        }
    }

    /// Marker for Postgres multirange wire serialization (`{[1,3),[5,8)}`), separate from `PgWire`
    /// so `Vec<PgRange<T>>` as a multirange (`"{...}"`) does not collide with `int4range[]`
    /// (`["[1,3)","[5,8)"]`). Blanket `Wire<M>` impls compose this over `Option` and `Vec`.
    #[doc(hidden)]
    pub struct PgMultirangeWire;

    impl<T: PgRangeText> Wire<PgMultirangeWire> for Vec<PgRange<T>> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::from("{");
            for (i, r) in self.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&format_pg_range(r));
            }
            out.push('}');
            serializer.serialize_str(&out)
        }
    }

    #[doc(hidden)]
    pub fn pg_multirange_wire<T: Wire<PgMultirangeWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
        value.serialize_wire(serializer)
    }

    /// Marker for Postgres `int2vector` wire serialization (`"1 2 3"`).
    #[doc(hidden)]
    pub struct PgInt2VectorWire;

    impl Wire<PgInt2VectorWire> for Vec<i16> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::new();
            for (i, v) in self.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                let _ = write!(out, "{v}");
            }
            serializer.serialize_str(&out)
        }
    }

    #[doc(hidden)]
    pub fn pg_int2vector_wire<T: Wire<PgInt2VectorWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
        value.serialize_wire(serializer)
    }

    /// Marker for Postgres `oidvector` wire serialization (`"23 25"`).
    #[doc(hidden)]
    pub struct PgOidVectorWire;

    impl Wire<PgOidVectorWire> for Vec<Oid> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut out = String::new();
            for (i, v) in self.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                let _ = write!(out, "{}", v.0);
            }
            serializer.serialize_str(&out)
        }
    }

    #[doc(hidden)]
    pub fn pg_oidvector_wire<T: Wire<PgOidVectorWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
        value.serialize_wire(serializer)
    }

    /// Marker for Postgres PostGIS `geometry`/`geography` EWKB hex wire serialization (bare hex,
    /// without `bytea`'s `\x` prefix).
    #[doc(hidden)]
    pub struct PgHexWire;

    impl Wire<PgHexWire> for Vec<u8> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&hex_bytes(self, ""))
        }
    }

    #[doc(hidden)]
    pub fn pg_hex_wire<T: Wire<PgHexWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
        value.serialize_wire(serializer)
    }
}

#[cfg(feature = "postgres")]
pub use pg_types::{
    pg_hex_wire, pg_int2vector_wire, pg_multirange_wire, pg_oidvector_wire, PgHexWire, PgInt2VectorWire, PgMultirangeWire, PgOidVectorWire, PgRangeText,
};

// --- MySQL wire impls ----------------------------------------------------------------------------

impl Wire<MysqlWire> for bool {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(u8::from(*self))
    }
}

impl Wire<MysqlWire> for Vec<u8> {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex_bytes(self, ""))
    }
}

impl Wire<MysqlWire> for f32 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if !v.is_finite() {
            return Err(serde::ser::Error::custom(format!("{v} is no MySQL float: MySQL holds finite floats alone")));
        }
        if v == 0.0 && v.is_sign_negative() {
            serialize_raw("-0e0", serializer)
        } else {
            serializer.serialize_f32(v)
        }
    }
}

impl Wire<MysqlWire> for f64 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if !v.is_finite() {
            return Err(serde::ser::Error::custom(format!("{v} is no MySQL double: MySQL holds finite floats alone")));
        }
        if v == 0.0 && v.is_sign_negative() {
            serialize_raw("-0e0", serializer)
        } else {
            serializer.serialize_f64(v)
        }
    }
}

#[cfg(feature = "rust_decimal")]
impl Wire<MysqlWire> for rust_decimal::Decimal {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(feature = "bigdecimal")]
impl Wire<MysqlWire> for bigdecimal::BigDecimal {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(feature = "chrono")]
mod mysql_chrono {
    use super::*;
    use ::chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};

    impl Wire<MysqlWire> for NaiveDate {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&format!("{:04}-{:02}-{:02}", self.year(), self.month(), self.day()))
        }
    }

    impl Wire<MysqlWire> for NaiveDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&mysql_datetime_text(self.year(), self.month() as u8, self.day() as u8, self.hour() as u8, self.minute() as u8, self.second() as u8, self.nanosecond(), false))
        }
    }

    impl Wire<MysqlWire> for DateTime<Utc> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&mysql_datetime_text(self.year(), self.month() as u8, self.day() as u8, self.hour() as u8, self.minute() as u8, self.second() as u8, self.nanosecond(), true))
        }
    }
}

#[cfg(feature = "time")]
mod mysql_time {
    use super::*;
    use ::time::{Date, OffsetDateTime, PrimitiveDateTime, UtcOffset};

    impl Wire<MysqlWire> for Date {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&format!("{:04}-{:02}-{:02}", self.year(), self.month() as u8, self.day()))
        }
    }

    impl Wire<MysqlWire> for PrimitiveDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let (d, t) = (self.date(), self.time());
            serializer.serialize_str(&mysql_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), false))
        }
    }

    impl Wire<MysqlWire> for OffsetDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let u = self.to_offset(UtcOffset::UTC);
            let (d, t) = (u.date(), u.time());
            serializer.serialize_str(&mysql_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), true))
        }
    }
}

#[cfg(feature = "mysql")]
impl Wire<MysqlWire> for crate::sqlx::mysql::types::MySqlTime {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

// --- SQLite wire impls ---------------------------------------------------------------------------

impl Wire<SqliteWire> for Vec<u8> {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex_bytes(self, ""))
    }
}

impl Wire<SqliteWire> for f32 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if v.is_nan() {
            return Err(serde::ser::Error::custom("NaN is no SQLite real: SQLite stores NaN as NULL"));
        }
        if v.is_infinite() {
            return serialize_raw(if v.is_sign_positive() { "9e999" } else { "-9e999" }, serializer);
        }
        if v == 0.0 && v.is_sign_negative() {
            serialize_raw("-0e0", serializer)
        } else {
            serializer.serialize_f32(v)
        }
    }
}

impl Wire<SqliteWire> for f64 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if v.is_nan() {
            return Err(serde::ser::Error::custom("NaN is no SQLite real: SQLite stores NaN as NULL"));
        }
        if v.is_infinite() {
            return serialize_raw(if v.is_sign_positive() { "9e999" } else { "-9e999" }, serializer);
        }
        if v == 0.0 && v.is_sign_negative() {
            serialize_raw("-0e0", serializer)
        } else {
            serializer.serialize_f64(v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct PgSample {
        #[serde(serialize_with = "pg_wire")]
        bytes: Vec<u8>,
        #[serde(serialize_with = "pg_wire")]
        maybe_bytes: Option<Vec<u8>>,
        #[serde(serialize_with = "pg_wire")]
        byte_list: Vec<Vec<u8>>,
        #[serde(serialize_with = "pg_wire")]
        floats: Vec<f64>,
    }

    #[test]
    fn postgres_wire_formats_bytes_floats_and_composes_over_option_and_vec() {
        let s = PgSample {
            bytes: vec![0x00, 0x0f, 0xff],
            maybe_bytes: None,
            byte_list: vec![vec![], vec![0xab, 0xcd]],
            floats: vec![1.5, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY],
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"bytes":"\\x000fff","maybe_bytes":null,"byte_list":["\\x","\\xabcd"],"floats":[1.5,"-0","NaN","Infinity","-Infinity"]}"#
        );
    }

    #[derive(Serialize)]
    struct SqliteSample {
        #[serde(serialize_with = "sqlite_wire")]
        bytes: Vec<u8>,
        #[serde(serialize_with = "sqlite_wire")]
        x: f64,
    }

    #[test]
    fn sqlite_wire_formats_bare_hex_and_special_floats() {
        assert_eq!(serde_json::to_string(&SqliteSample { bytes: vec![0x00, 0xff], x: f64::INFINITY }).unwrap(), r#"{"bytes":"00ff","x":9e999}"#);
        assert_eq!(serde_json::to_string(&SqliteSample { bytes: vec![], x: f64::NEG_INFINITY }).unwrap(), r#"{"bytes":"","x":-9e999}"#);
        assert_eq!(serde_json::to_string(&SqliteSample { bytes: vec![], x: -0.0 }).unwrap(), r#"{"bytes":"","x":-0e0}"#);
        assert!(serde_json::to_string(&SqliteSample { bytes: vec![], x: f64::NAN }).is_err());
    }

    #[derive(Serialize)]
    struct MysqlFloat {
        #[serde(serialize_with = "mysql_wire")]
        bytes: Vec<u8>,
        #[serde(serialize_with = "mysql_wire")]
        x: f64,
        #[serde(serialize_with = "mysql_wire")]
        flag: bool,
    }

    #[test]
    fn mysql_wire_formats_bare_hex_and_rejects_non_finite_floats() {
        assert_eq!(serde_json::to_string(&MysqlFloat { bytes: vec![0xde, 0xad], x: -0.0, flag: true }).unwrap(), r#"{"bytes":"dead","x":-0e0,"flag":1}"#);
        assert_eq!(serde_json::to_string(&MysqlFloat { bytes: vec![], x: 1.5, flag: false }).unwrap(), r#"{"bytes":"","x":1.5,"flag":0}"#);
        assert!(serde_json::to_string(&MysqlFloat { bytes: vec![], x: f64::NAN, flag: false }).is_err());
        assert!(serde_json::to_string(&MysqlFloat { bytes: vec![], x: f64::INFINITY, flag: false }).is_err());
    }

    #[test]
    fn pg_json_array_wire_refuses_nested_json_arrays() {
        #[derive(Serialize)]
        struct Docs {
            #[serde(serialize_with = "pg_json_array_wire")]
            items: Option<Vec<Option<serde_json::Value>>>,
        }
        assert_eq!(
            serde_json::to_string(&Docs { items: Some(vec![Some(serde_json::json!({"a": 1})), None, Some(serde_json::json!("x"))]) }).unwrap(),
            r#"{"items":[{"a":1},null,"x"]}"#
        );
        assert_eq!(serde_json::to_string(&Docs { items: None }).unwrap(), r#"{"items":null}"#);
        assert!(serde_json::to_string(&Docs { items: Some(vec![Some(serde_json::json!([1, 2]))]) }).is_err());
    }

    #[test]
    fn vector_wire_preserves_negative_zero_and_refuses_non_finite() {
        #[derive(Serialize)]
        struct V(#[serde(serialize_with = "ser")] Vec<f32>);
        fn ser<S: Serializer>(v: &Vec<f32>, s: S) -> Result<S::Ok, S::Error> {
            pg_f32_vector(v, s)
        }
        assert_eq!(serde_json::to_string(&V(vec![-0.0, 1.0, 2.5])).unwrap(), r#""[-0,1,2.5]""#);
        assert!(serde_json::to_string(&V(vec![f32::NAN])).is_err());
        assert!(serde_json::to_string(&V(vec![f32::INFINITY])).is_err());
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_special_types_serialize_as_postgres_text() {
        use crate::sqlx::postgres::types::{Oid, PgBox, PgCircle, PgHstore, PgInterval, PgLSeg, PgLine, PgMoney, PgPath, PgPoint, PgPolygon};

        #[derive(Serialize)]
        struct All {
            #[serde(serialize_with = "pg_wire")]
            interval: PgInterval,
            #[serde(serialize_with = "pg_wire")]
            money: PgMoney,
            #[serde(serialize_with = "pg_wire")]
            neg_money: PgMoney,
            #[serde(serialize_with = "pg_wire")]
            oid: Oid,
            #[serde(serialize_with = "pg_wire")]
            hstore: PgHstore,
            #[serde(serialize_with = "pg_wire")]
            point: PgPoint,
            #[serde(serialize_with = "pg_wire")]
            line: PgLine,
            #[serde(serialize_with = "pg_wire")]
            lseg: PgLSeg,
            #[serde(serialize_with = "pg_wire")]
            area: PgBox,
            #[serde(serialize_with = "pg_wire")]
            path: PgPath,
            #[serde(serialize_with = "pg_wire")]
            polygon: PgPolygon,
            #[serde(serialize_with = "pg_wire")]
            circle: PgCircle,
        }

        let hstore = PgHstore([("a\"b".into(), Some("c\\d".into())), ("gone".into(), None)].into_iter().collect());
        let v = All {
            interval: PgInterval { months: 14, days: -2, microseconds: 500 },
            money: PgMoney(12345),
            neg_money: PgMoney(-5),
            oid: Oid(42),
            hstore,
            point: PgPoint { x: 1.5, y: -2.0 },
            line: PgLine { a: 1.0, b: -1.0, c: 0.0 },
            lseg: PgLSeg { start_x: 0.0, start_y: 0.0, end_x: 2.0, end_y: 2.0 },
            area: PgBox { upper_right_x: 3.0, upper_right_y: 4.0, lower_left_x: 1.0, lower_left_y: 2.0 },
            path: PgPath { closed: false, points: vec![PgPoint { x: 0.0, y: 0.0 }, PgPoint { x: 1.0, y: 1.0 }] },
            polygon: PgPolygon { points: vec![PgPoint { x: 0.0, y: 0.0 }, PgPoint { x: 1.0, y: 0.0 }, PgPoint { x: 0.0, y: 1.0 }] },
            circle: PgCircle { x: 1.0, y: 2.0, radius: 3.0 },
        };
        let got: serde_json::Value = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(got["interval"], "+14 mons -2 days +0:00:00.000500");
        assert_eq!(got["money"], "123.45");
        assert_eq!(got["neg_money"], "-0.05");
        assert_eq!(got["oid"], 42);
        assert_eq!(got["hstore"], r#""a\"b"=>"c\\d", "gone"=>NULL"#);
        assert_eq!(got["point"], "(1.5,-2)");
        assert_eq!(got["line"], "{1,-1,0}");
        assert_eq!(got["lseg"], "[(0,0),(2,2)]");
        assert_eq!(got["area"], "((3,4),(1,2))");
        assert_eq!(got["path"], "[(0,0),(1,1)]");
        assert_eq!(got["polygon"], "((0,0),(1,0),(0,1))");
        assert_eq!(got["circle"], "<(1,2),3>");
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_ranges_multiranges_extensions_and_vectors_wire_serialize() {
        use crate::sqlx::postgres::types::{Oid, PgCube, PgLQuery, PgLTree, PgRange};
        use std::ops::Bound;
        use std::str::FromStr;

        #[derive(Serialize)]
        struct Extra {
            #[serde(serialize_with = "pg_wire")]
            r: PgRange<i32>,
            #[serde(serialize_with = "pg_multirange_wire")]
            mr: Vec<PgRange<i32>>,
            #[serde(serialize_with = "pg_multirange_wire")]
            mr_empty: Vec<PgRange<i32>>,
            #[serde(serialize_with = "pg_wire")]
            ltree: PgLTree,
            #[serde(serialize_with = "pg_wire")]
            lquery: PgLQuery,
            #[serde(serialize_with = "pg_wire")]
            cube: PgCube,
            #[serde(serialize_with = "pg_int2vector_wire")]
            i2v: Vec<i16>,
            #[serde(serialize_with = "pg_oidvector_wire")]
            oidv: Vec<Oid>,
            #[serde(serialize_with = "pg_hex_wire")]
            ewkb: Vec<u8>,
        }

        let v = Extra {
            r: PgRange { start: Bound::Included(1), end: Bound::Excluded(5) },
            mr: vec![
                PgRange { start: Bound::Included(1), end: Bound::Excluded(3) },
                PgRange { start: Bound::Included(5), end: Bound::Unbounded },
            ],
            mr_empty: vec![],
            ltree: PgLTree::from_str("Top.Science.Astronomy").unwrap(),
            lquery: PgLQuery::from_str("*.Astronomy.*").unwrap(),
            cube: PgCube::MultiDimension(vec![vec![1.0, 2.0], vec![3.0, 4.0]]),
            i2v: vec![1, 2, 3],
            oidv: vec![Oid(23), Oid(25)],
            ewkb: vec![0x01, 0x01, 0x00, 0x00],
        };
        let got: serde_json::Value = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(got["r"], "[1,5)");
        assert_eq!(got["mr"], "{[1,3),[5,)}");
        assert_eq!(got["mr_empty"], "{}");
        assert_eq!(got["ltree"], "Top.Science.Astronomy");
        assert_eq!(got["lquery"], "*.Astronomy.*");
        assert_eq!(got["cube"], "(1,2),(3,4)");
        assert_eq!(got["i2v"], "1 2 3");
        assert_eq!(got["oidv"], "23 25");
        assert_eq!(got["ewkb"], "01010000");
    }

    #[cfg(feature = "chrono")]
    #[test]
    fn chrono_dates_format_for_postgres_and_mysql() {
        use ::chrono::{NaiveDate, NaiveTime, TimeZone, Utc};

        #[derive(Serialize)]
        struct Dates {
            #[serde(serialize_with = "pg_wire")]
            pg_date: NaiveDate,
            #[serde(serialize_with = "pg_wire")]
            pg_bc: NaiveDate,
            #[serde(serialize_with = "pg_wire")]
            pg_time: NaiveTime,
            #[serde(serialize_with = "pg_wire")]
            pg_ts: ::chrono::NaiveDateTime,
            #[serde(serialize_with = "pg_wire")]
            pg_tstz: ::chrono::DateTime<Utc>,
            #[serde(serialize_with = "mysql_wire")]
            my_ts: ::chrono::NaiveDateTime,
            #[serde(serialize_with = "mysql_wire")]
            my_tstz: ::chrono::DateTime<Utc>,
        }

        let d = NaiveDate::from_ymd_opt(2026, 10, 15).unwrap();
        let t = NaiveTime::from_hms_micro_opt(12, 34, 56, 780_000).unwrap();
        let dt = d.and_time(t);
        let utc = Utc.from_utc_datetime(&dt);
        let got: serde_json::Value = serde_json::from_str(
            &serde_json::to_string(&Dates {
                pg_date: d,
                pg_bc: NaiveDate::from_ymd_opt(0, 1, 2).unwrap(),
                pg_time: t,
                pg_ts: dt,
                pg_tstz: utc,
                my_ts: dt,
                my_tstz: utc,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(got["pg_date"], "2026-10-15");
        assert_eq!(got["pg_bc"], "0001-01-02 BC");
        assert_eq!(got["pg_time"], "12:34:56.78");
        assert_eq!(got["pg_ts"], "2026-10-15 12:34:56.78");
        assert_eq!(got["pg_tstz"], "2026-10-15 12:34:56.78+00");
        assert_eq!(got["my_ts"], "2026-10-15 12:34:56.78");
        assert_eq!(got["my_tstz"], "2026-10-15 12:34:56.78+00:00");
    }

    #[cfg(feature = "time")]
    #[test]
    fn time_crate_dates_serialize_as_strings_not_tuples() {
        use ::time::{Date, Month, OffsetDateTime, Time, UtcOffset};

        #[derive(Serialize)]
        struct Dates {
            #[serde(serialize_with = "pg_wire")]
            d: Date,
            #[serde(serialize_with = "pg_wire")]
            t: Time,
            #[serde(serialize_with = "mysql_wire")]
            ts: ::time::PrimitiveDateTime,
            #[serde(serialize_with = "mysql_wire")]
            tstz: OffsetDateTime,
        }

        let d = Date::from_calendar_date(2026, Month::October, 15).unwrap();
        let t = Time::from_hms_micro(12, 34, 56, 780_000).unwrap();
        let ts = d.with_time(t);
        let tstz = ts.assume_offset(UtcOffset::from_hms(2, 0, 0).unwrap());
        let got: serde_json::Value = serde_json::from_str(&serde_json::to_string(&Dates { d, t, ts, tstz }).unwrap()).unwrap();
        assert_eq!(got["d"], "2026-10-15");
        assert_eq!(got["t"], "12:34:56.78");
        assert_eq!(got["ts"], "2026-10-15 12:34:56.78");
        assert_eq!(got["tstz"], "2026-10-15 10:34:56.78+00:00");
    }
}
