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

use crate::finite::Held;
use crate::fit::{fit_json, Limit};
use crate::json::{entries, shallow};
use crate::nested::even_json;
#[cfg(feature = "_sqlx")]
use crate::sqlx;
use serde::ser::SerializeSeq;
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::marker::PhantomData;

/// JSON text bound to a parameter the statement reads as JSON (`::row(…)` and `::rows(…)`).
#[doc(hidden)]
#[cfg_attr(not(any(feature = "_sqlx", feature = "tokio_postgres_0_7", feature = "tiberius_0_13")), allow(dead_code))]
pub struct JsonText(pub(crate) Result<String, String>);

/// Serializes `value` into [`JsonText`] for binding as one JSON parameter.
#[doc(hidden)]
pub fn json_text<T: Serialize + ?Sized>(value: &T) -> JsonText {
    JsonText(serde_json::to_string(value).map_err(|e| e.to_string()))
}

#[cfg(feature = "postgres")]
impl crate::pg_binary::PgWrite for JsonText {
    fn write_pg(&self, _: crate::pg_binary::PgType, out: &mut Vec<u8>) -> Result<(), crate::BoxError> {
        out.extend_from_slice(self.0.as_ref().map_err(String::as_str)?.as_bytes());
        Ok(())
    }
}

#[cfg(feature = "_sqlx")]
mod json_text_on_sqlx {
    use super::JsonText;
    use crate::__private::ArgumentBuffer;
    use crate::sqlx;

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
}

/// A MySQL insert of the rows of a structured parameter, some of whose members take their columns'
/// defaults where a call leaves them out.
#[doc(hidden)]
#[cfg(feature = "_sqlx")]
pub struct Insert {
    /// The parameter, a list of rows (`many`) or one.
    pub name: &'static str,
    pub many: bool,
    /// Each member, and whether a row may leave it out.
    pub members: &'static [(&'static str, bool)],
    /// The statement's lists with an entry for each member, the last first: the bytes one takes, and its entries.
    pub lists: &'static [(usize, usize, &'static [&'static str])],
}

#[cfg(feature = "_sqlx")]
impl Insert {
    /// `sql` with the columns `rows` gives, the same ones in every row, since one insert writes them all.
    pub fn sql(&self, sql: &str, rows: &JsonText) -> Result<String, sqlx::Error> {
        let fail = |why: String| sqlx::Error::Encode(format!("the parameter {}: {why}", self.name).into());
        let text = rows.0.as_ref().map_err(|why| sqlx::Error::Encode(why.clone().into()))?;
        let rows = rows_of(text, self.many).map_err(fail)?;
        let mut sql = sql.to_string();
        let Some(first) = rows.first() else { return Ok(sql) };
        for (member, _) in self.members.iter().filter(|(_, optional)| *optional) {
            let given = first.contains_key(*member);
            if let Some(row) = rows.iter().position(|row| row.contains_key(*member) != given) {
                let (here, there) = if given { ("leaves out", "gives") } else { ("gives", "leaves out") };
                return Err(fail(format!("row {} {here} {member}, which row 1 {there}. One insert writes every row, and a member left out takes its column's default in all of them: give {member} in every row, or in none", row + 1)));
            }
        }
        for (start, end, entries) in self.lists {
            let kept: Vec<&str> = entries.iter().zip(self.members).filter(|(_, (member, optional))| !optional || first.contains_key(*member)).map(|(entry, _)| *entry).collect();
            if kept.is_empty() {
                return Err(fail("every member is left out, so the insert would name no column: give one at least".to_string()));
            }
            sql.replace_range(*start..*end, &kept.join(", "));
        }
        Ok(sql)
    }
}

/// The rows of a structured parameter's text, each its members' own text.
fn rows_of(text: &str, many: bool) -> Result<Vec<BTreeMap<String, &RawValue>>, String> {
    let rows: Vec<&RawValue> = if many { serde_json::from_str(text) } else { serde_json::from_str(text).map(|row| vec![row]) }.map_err(|e| e.to_string())?;
    let mut read = Vec::with_capacity(rows.len());
    for (i, row) in rows.into_iter().enumerate() {
        read.push(entries(row.get()).map_err(|why| if many { format!("row {} {why}", i + 1) } else { why })?.into_iter().collect());
    }
    Ok(read)
}

/// Writes the keys an object's struct doesn't name, `rest`, beside the fields `named`, none of which it may hold too:
/// a database reads either one of two equal keys.
#[doc(hidden)]
pub fn json_rest<S: Serializer>(named: &[&str], rest: &serde_json::Map<String, serde_json::Value>, serializer: S) -> Result<S::Ok, S::Error> {
    match rest.keys().find(|key| named.contains(&key.as_str())) {
        Some(key) => Err(serde::ser::Error::custom(format!("{key:?} has a field of its own, and is among the additional properties too"))),
        None => rest.serialize(serializer),
    }
}

/// Reads a key its object may leave out: `Some` of whatever is there, so that a `null` isn't taken for a key left out.
#[doc(hidden)]
pub fn given<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(value: D) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

/// Writes the JSON member `name`, none for NULL, and refuses JSON's own null, which the database would read as
/// SQL NULL.
#[doc(hidden)]
pub fn json_member<T: Serialize, S: Serializer>(name: &str, value: Option<&T>, serializer: S) -> Result<S::Ok, S::Error> {
    let Some(value) = value else { return serializer.serialize_none() };
    let text = serde_json::to_string(&Held(value)).map_err(serde::ser::Error::custom)?;
    if text == "null" {
        return Err(serde::ser::Error::custom(format!("the member {name} holds JSON's null, which the database reads as NULL inside rows: pass None where it may be NULL, or bind the value as a parameter of its own")));
    }
    serialize_raw(&text, serializer)
}

/// What a structured parameter's member is held to as it is written, where its type doesn't hold it by itself.
#[doc(hidden)]
pub enum Rule {
    /// Declared `not null`, and whether a row may leave it out, for its column's default. The statement passes
    /// over a row where one is NULL, taking it that none is.
    NotNull { optional: bool },
    /// A MySQL SET's labels, any other of which the database leaves out.
    Set(&'static [&'static str]),
    /// What the type its column list writes for it holds, past which the database rounds.
    Fits(Limit),
    /// A MySQL float or decimal, whose digits go as text: of a JSON number, MySQL may read the double beside it.
    /// One that `narrows` is a FLOAT.
    Digits { narrows: bool },
    /// The JSON Schema its column list writes.
    Schema(&'static crate::json_schema::JsonSchema),
    /// A kind of value the project file asks for the text of: what its type holds, as [`Rule::Fits`], and the text its
    /// database is sent for the one the row writes, within that, or why it is none of that kind.
    Text { limit: Option<Limit>, write: WriteText },
}

type WriteText = fn(&str, Option<Limit>) -> Result<String, String>;

/// `value`, the JSON of a text or a list of them, each as `write` gives it, or none where it is the same. A value that
/// is no text, as a number, is held to `limit` alone.
fn written_texts(value: &str, limit: Option<Limit>, write: WriteText) -> Result<Option<String>, String> {
    let json = |e: serde_json::Error| e.to_string();
    match value.as_bytes().first() {
        Some(b'"') => {
            let text: String = serde_json::from_str(value).map_err(json)?;
            let written = write(&text, limit)?;
            (written != text).then(|| serde_json::to_string(&written).map_err(json)).transpose()
        }
        Some(b'[') => {
            let items: Vec<&RawValue> = serde_json::from_str(value).map_err(json)?;
            let written = items.iter().map(|item| written_texts(item.get(), limit, write)).collect::<Result<Vec<_>, _>>()?;
            let changed = written.iter().any(Option::is_some);
            let items = items.iter().zip(written).map(|(item, written)| written.unwrap_or_else(|| item.get().to_owned())).collect::<Vec<_>>();
            Ok(changed.then(|| format!("[{}]", items.join(","))))
        }
        _ => Ok(match limit.map(|limit| fit_json(value, limit)).transpose()? {
            Some(Cow::Owned(value)) => Some(value),
            _ => None,
        }),
    }
}

/// What a value a crate's own type writes may be, where the database would store another with no error.
#[doc(hidden)]
pub enum Form {
    /// Anything: its database refuses what it can't hold.
    Any,
    /// A row, or a row value, with these keys alone, each of its own form. The database passes over any other, so
    /// that a misspelt one leaves NULL, or the column's default.
    Fields(&'static [(&'static str, Form)]),
    /// A Postgres array of these, whose lists each have one length in a dimension.
    Array(&'static Form),
}

impl Form {
    /// Refuses a value of another form, which a text isn't, as a row value written `(1,a)`.
    fn hold(&self, value: &RawValue) -> Result<(), String> {
        match (self, value.get().as_bytes().first()) {
            (Form::Fields(fields), Some(b'{')) => entries(value.get())?.into_iter().try_for_each(|(key, value)| match fields.iter().find(|(field, _)| *field == key) {
                Some((_, form)) => form.hold(value).map_err(|why| format!("holds a {key} that {why}")),
                None => Err(format!("has {key:?}, which its type has no field for")),
            }),
            (Form::Array(form), Some(b'[')) => {
                even_json(value).map_err(|why| format!("can't be sent: {why}"))?;
                form.each(value)
            }
            _ => Ok(()),
        }
    }

    /// Holds each value of an array, whatever its dimensions, to this form.
    fn each(&self, list: &RawValue) -> Result<(), String> {
        let list: Vec<&RawValue> = serde_json::from_str(list.get()).map_err(|e| e.to_string())?;
        list.into_iter().try_for_each(|value| if value.get().starts_with('[') { self.each(value) } else { self.hold(value) })
    }
}

/// The structured parameter `name` as [`json_text`] writes it, each row held to `form` and each of `members` to its
/// rule: `many` for `::rows(…)`, a list of them, and one alone for `::row(…)`.
#[doc(hidden)]
pub fn held_rows<T: Serialize + ?Sized>(name: &str, many: bool, form: &Form, members: &[(&str, Rule)], value: &T) -> JsonText {
    let json = |e: serde_json::Error| e.to_string();
    let check = || {
        let text = serde_json::to_string(&Held(value)).map_err(json)?;
        // Every other member goes as it was written, digit for digit.
        let mut changed: Vec<(usize, &str, Box<RawValue>)> = Vec::new();
        let mut rows = rows_of(&text, many)?;
        for (i, row) in rows.iter().enumerate() {
            if let Form::Fields(fields) = form {
                for (key, value) in row {
                    let Some((_, form)) = fields.iter().find(|(member, _)| member == key) else {
                        return Err(format!("row {} has {key:?}, which the column list doesn't name", i + 1));
                    };
                    if !matches!(form, Form::Any) {
                        shallow(value.get()).and_then(|_| form.hold(value)).map_err(|why| format!("the member {key} {why}"))?;
                    }
                }
            }
            for (member, rule) in members {
                let value = row.get(*member).map(|value| value.get());
                match rule {
                    Rule::NotNull { optional } if value == Some("null") || value.is_none() && !optional => {
                        return Err(format!("row {} has no {member}, which is declared `not null`", i + 1));
                    }
                    Rule::NotNull { .. } => {}
                    Rule::Set(labels) => {
                        if let Some(text) = value.map(|value| set_member(member, labels, value)).transpose()?.flatten() {
                            changed.push((i, member, serde_json::value::to_raw_value(&text).map_err(json)?));
                        }
                    }
                    Rule::Digits { narrows } => {
                        let Some(number) = value.filter(|value| value.starts_with(|c: char| c == '-' || c.is_ascii_digit())) else { continue };
                        let digits = match (number.parse::<f32>(), number.parse::<f64>()) {
                            // An `f32` writes its shortest digits, which MySQL reads as a double first: one past the
                            // largest FLOAT, or nearer another.
                            (Ok(float), Ok(double)) if *narrows && float.is_finite() && (double.abs() > f64::from(f32::MAX) || double as f32 != float) => format!("\"{:e}\"", f64::from(float)),
                            _ => format!("\"{number}\""),
                        };
                        changed.push((i, member, RawValue::from_string(digits).map_err(json)?));
                    }
                    Rule::Schema(schema) => {
                        // One that is null is SQL's NULL.
                        let Some(value) = value.filter(|value| *value != "null") else { continue };
                        let value: &RawValue = serde_json::from_str(value).map_err(json)?;
                        if let Some(value) = schema.check(value).map_err(|why| if many { format!("{member} of row {} {why}", i + 1) } else { format!("{member} {why}") })? {
                            changed.push((i, member, value));
                        }
                    }
                    Rule::Text { limit, write } => {
                        if let Some(value) = shallow(value.unwrap_or("null")).and_then(|value| written_texts(value, *limit, *write)).map_err(|why| format!("the member {member} {why}"))? {
                            changed.push((i, member, RawValue::from_string(value).map_err(json)?));
                        }
                    }
                    Rule::Fits(limit) => {
                        if let Cow::Owned(value) = shallow(value.unwrap_or("null")).and_then(|value| fit_json(value, *limit)).map_err(|why| format!("the member {member} {why}"))? {
                            changed.push((i, member, RawValue::from_string(value).map_err(json)?));
                        }
                    }
                }
            }
        }
        if changed.is_empty() {
            return Ok(text);
        }
        for (i, member, value) in &changed {
            rows[*i].insert(member.to_string(), value);
        }
        if many { serde_json::to_string(&rows) } else { serde_json::to_string(&rows[0]) }.map_err(json)
    };
    JsonText(check().map_err(|why: String| format!("the parameter {name}: {why}")))
}

/// The text of the SET `member` that a row of the crate's own type writes as the list `value` of its labels, none
/// for one it writes as MySQL does. One the SET lacks is refused, which MySQL leaves out inside rows with no error.
fn set_member(member: &str, labels: &[&str], value: &str) -> Result<Option<String>, String> {
    let (text, list) = match (serde_json::from_str::<String>(value), serde_json::from_str::<Vec<String>>(value)) {
        (Ok(text), _) => (text, None),
        (_, Ok(list)) => (String::new(), Some(list)),
        _ => return Ok(None),
    };
    let held: Vec<&str> = list.as_ref().map_or_else(|| set_labels(&text).collect(), |list| list.iter().map(String::as_str).collect());
    if let Some(other) = held.iter().find(|label| !labels.contains(label)) {
        return Err(format!("the member {member} is a SET of {}, and holds {other:?}", labels.iter().map(|label| format!("{label:?}")).collect::<Vec<_>>().join(", ")));
    }
    Ok(list.is_some().then(|| held.join(",")))
}

/// A SET's labels, from the text MySQL gives of it.
#[doc(hidden)]
pub fn set_labels(text: &str) -> impl Iterator<Item = &str> {
    text.split(',').filter(|_| !text.is_empty())
}

/// A SET's labels as MySQL takes them.
#[doc(hidden)]
pub fn set_text(labels: impl Iterator<Item = impl AsRef<str>>) -> String {
    let mut text = String::new();
    for (i, label) in labels.enumerate() {
        text.push_str(if i > 0 { "," } else { "" });
        text.push_str(label.as_ref());
    }
    text
}

/// A SET member's value, or one that may be NULL.
#[doc(hidden)]
pub trait SetValue {
    fn text(&self) -> Option<String>;
}

impl<T: crate::Enum> SetValue for Vec<T> {
    fn text(&self) -> Option<String> {
        Some(set_text(self.iter().map(|value| value.label())))
    }
}

impl SetValue for Vec<String> {
    fn text(&self) -> Option<String> {
        Some(set_text(self.iter()))
    }
}

impl<T: SetValue> SetValue for Option<T> {
    fn text(&self) -> Option<String> {
        self.as_ref().and_then(SetValue::text)
    }
}

/// Writes a SET member of a `::row(…)` or `::rows(…)` struct.
#[doc(hidden)]
pub fn set_wire<T: SetValue, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    value.text().serialize(serializer)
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

/// A Postgres `json[]` or `jsonb[]` member of a `::row(…)` or `::rows(…)` struct, as the text of a Postgres
/// array of its documents. As a JSON array, a document that is an array would be read as another dimension of
/// the SQL array, and JSON's own null as SQL NULL.
#[doc(hidden)]
pub trait PgJsonArray {
    fn array_text(&self) -> serde_json::Result<Option<String>>;
}

impl<T: Serialize> PgJsonArray for Vec<Option<T>> {
    fn array_text(&self) -> serde_json::Result<Option<String>> {
        let mut out = String::from("{");
        for (i, document) in self.iter().enumerate() {
            out.push_str(if i > 0 { "," } else { "" });
            match document {
                Some(document) => {
                    let text = serde_json::to_string(document)?;
                    out.push('"');
                    out.push_str(&text.replace('\\', "\\\\").replace('"', "\\\""));
                    out.push('"');
                }
                None => out.push_str("NULL"),
            }
        }
        out.push('}');
        Ok(Some(out))
    }
}

impl<T: PgJsonArray> PgJsonArray for Option<T> {
    fn array_text(&self) -> serde_json::Result<Option<String>> {
        self.as_ref().map_or(Ok(None), PgJsonArray::array_text)
    }
}

#[doc(hidden)]
pub fn pg_json_array_wire<T: PgJsonArray, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    value.array_text().map_err(serde::ser::Error::custom)?.serialize(serializer)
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
    let raw = RawValue::from_string(json.to_string()).map_err(serde::ser::Error::custom)?;
    raw.serialize(serializer)
}

/// A time of day to the microsecond: the nanoseconds past it cut off, as sqlx cuts them off a time of
/// day it binds on Postgres and any time it binds on MySQL, where the database would round the text. So
/// a value inside a `::rows(…)` parameter is stored as the same value bound alone is. A Postgres
/// timestamp is first brought to the microsecond sqlx binds for it (`pg_bound`).
#[cfg(any(feature = "chrono", feature = "_time"))]
fn push_time(out: &mut String, hour: u8, minute: u8, second: u8, nanosecond: u32) {
    let _ = write!(out, "{hour:02}:{minute:02}:{second:02}");
    let micros = nanosecond / 1000;
    if micros != 0 {
        let frac = format!("{micros:06}");
        out.push('.');
        out.push_str(frac.trim_end_matches('0'));
    }
}

#[cfg(any(feature = "chrono", feature = "_time"))]
fn pg_date_text(year: i32, month: u8, day: u8) -> String {
    if year >= 1 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        let bc = 1i64 - i64::from(year);
        format!("{bc:04}-{month:02}-{day:02} BC")
    }
}

#[cfg(any(feature = "chrono", feature = "_time"))]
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

#[cfg(any(feature = "chrono", feature = "_time"))]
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
    use ::chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Timelike, Utc};

    /// The timestamp sqlx binds for `v`: whole microseconds from 2000-01-01, cut toward zero, so one
    /// before 2000 with a fraction of a microsecond is the microsecond after it.
    fn pg_bound(v: NaiveDateTime) -> Option<NaiveDateTime> {
        let epoch = NaiveDate::from_ymd_opt(2000, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0)).expect("2000-01-01 is a date");
        epoch.checked_add_signed(TimeDelta::microseconds((v - epoch).num_microseconds()?))
    }

    pub(super) fn pg_datetime(v: NaiveDateTime, utc: bool) -> String {
        // Only a leap second at the end of chrono's last day can carry beyond its date range.
        let Some(v) = pg_bound(v) else {
            return pg_datetime_text(NaiveDate::MAX.year() + 1, 1, 1, 0, 0, 0, v.nanosecond() % 1_000_000_000, utc);
        };
        pg_datetime_text(v.year(), v.month() as u8, v.day() as u8, v.hour() as u8, v.minute() as u8, v.second() as u8, v.nanosecond(), utc)
    }

    // Chrono represents a leap second with a fraction >= 1s. sqlx counts from midnight,
    // including that second; 24:00:00 is distinct from 00:00:00 on Postgres.
    pub(super) fn pg_clock(v: NaiveTime) -> String {
        let seconds = v.num_seconds_from_midnight() + v.nanosecond() / 1_000_000_000;
        let mut out = String::with_capacity(24);
        push_time(&mut out, (seconds / 3600) as u8, (seconds / 60 % 60) as u8, (seconds % 60) as u8, v.nanosecond() % 1_000_000_000);
        out
    }

    impl Wire<PgWire> for NaiveDate {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_date_text(self.year(), self.month() as u8, self.day() as u8))
        }
    }

    impl Wire<PgWire> for NaiveTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_clock(*self))
        }
    }

    impl Wire<PgWire> for NaiveDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_datetime(*self, false))
        }
    }

    impl Wire<PgWire> for DateTime<Utc> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_datetime(self.naive_utc(), true))
        }
    }
}

#[cfg(feature = "_time")]
mod pg_time {
    use super::*;
    use ::time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

    /// The timestamp sqlx binds for `v`: whole microseconds from 2000-01-01, cut toward zero, so one
    /// before 2000 with a fraction of a microsecond is the microsecond after it.
    pub(super) fn pg_bound(v: PrimitiveDateTime) -> PrimitiveDateTime {
        let epoch = Date::from_calendar_date(2000, Month::January, 1).expect("2000-01-01 is a date").midnight();
        i64::try_from((v - epoch).whole_microseconds()).ok().and_then(|us| epoch.checked_add(Duration::microseconds(us))).unwrap_or(v)
    }

    pub(super) fn pg_datetime(v: PrimitiveDateTime, utc: bool) -> String {
        let (d, t) = { let v = pg_bound(v); (v.date(), v.time()) };
        pg_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), utc)
    }

    pub(super) fn utc(v: &OffsetDateTime) -> Result<PrimitiveDateTime, &'static str> {
        let u = v.checked_to_offset(UtcOffset::UTC).ok_or("the timestamp is outside time's range in UTC")?;
        Ok(PrimitiveDateTime::new(u.date(), u.time()))
    }

    pub(super) fn pg_clock(v: Time) -> String {
        let mut out = String::with_capacity(18);
        push_time(&mut out, v.hour(), v.minute(), v.second(), v.nanosecond());
        out
    }

    impl Wire<PgWire> for Date {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_date_text(self.year(), self.month() as u8, self.day()))
        }
    }

    impl Wire<PgWire> for Time {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_clock(*self))
        }
    }

    impl Wire<PgWire> for PrimitiveDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_datetime(*self, false))
        }
    }

    impl Wire<PgWire> for OffsetDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&pg_datetime(utc(self).map_err(serde::ser::Error::custom)?, true))
        }
    }
}

#[cfg(feature = "postgres")]
mod pg_types {
    use super::*;
    use crate::BoxError as BoxDynError;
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

    /// sqlx 0.8 has older versions of two crates than reylo's own.
    #[cfg(feature = "sqlx_0_8")]
    mod of_sqlx_0_8 {
        #[cfg(feature = "ipnetwork")]
        impl super::Wire<super::PgWire> for crate::sqlx::types::ipnetwork::IpNetwork {
            fn serialize_wire<S: super::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.to_string())
            }
        }

        #[cfg(feature = "ipnetwork")]
        impl super::PgRangeText for crate::sqlx::types::ipnetwork::IpNetwork {
            fn pg_range_text(&self) -> Result<String, super::BoxDynError> {
                Ok(self.to_string())
            }
        }

        #[cfg(feature = "bit-vec")]
        impl super::Wire<super::PgWire> for crate::sqlx::types::BitVec {
            fn serialize_wire<S: super::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let bits: String = self.iter().map(|b| if b { '1' } else { '0' }).collect();
                serializer.serialize_str(&bits)
            }
        }
    }

    #[cfg(feature = "ipnetwork")]
    impl Wire<PgWire> for ::ipnetwork::IpNetwork {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&self.to_string())
        }
    }

    #[cfg(feature = "ipnet")]
    impl Wire<PgWire> for ::ipnet::IpNet {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&self.to_string())
        }
    }

    #[cfg(feature = "bit-vec")]
    impl Wire<PgWire> for ::bit_vec::BitVec {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let bits: String = self.iter().map(|b| if b { '1' } else { '0' }).collect();
            serializer.serialize_str(&bits)
        }
    }

    #[cfg(any(feature = "chrono", feature = "_time"))]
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

    /// Formats a value as Postgres's text form for use inside a range literal (`[lb,ub)`),
    /// multirange literal (`{[1,3),[5,8)}`), or composite literal.
    #[doc(hidden)]
    pub trait PgRangeText {
        fn pg_range_text(&self) -> Result<String, BoxDynError>;
    }

    impl PgRangeText for bool { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    impl PgRangeText for i8 { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    impl PgRangeText for i16 { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    impl PgRangeText for i32 { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    impl PgRangeText for i64 { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    impl PgRangeText for f32 {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            let mut out = String::new();
            push_pg_f64(&mut out, f64::from(*self));
            Ok(out)
        }
    }
    impl PgRangeText for f64 {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            let mut out = String::new();
            push_pg_f64(&mut out, *self);
            Ok(out)
        }
    }
    impl PgRangeText for String { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.clone()) } }
    #[cfg(feature = "uuid")]
    impl PgRangeText for ::uuid::Uuid { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    #[cfg(feature = "ipnetwork")]
    impl PgRangeText for ::ipnetwork::IpNetwork { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    #[cfg(feature = "ipnet")]
    impl PgRangeText for ::ipnet::IpNet { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    #[cfg(feature = "mac_address")]
    impl PgRangeText for ::mac_address::MacAddress { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    #[cfg(feature = "rust_decimal")]
    impl PgRangeText for rust_decimal::Decimal { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    #[cfg(feature = "bigdecimal")]
    impl PgRangeText for bigdecimal::BigDecimal { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.to_string()) } }
    #[cfg(feature = "chrono")]
    impl PgRangeText for ::chrono::NaiveTime {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(super::pg_chrono::pg_clock(*self))
        }
    }
    #[cfg(feature = "chrono")]
    impl PgRangeText for ::chrono::NaiveDate {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            use ::chrono::Datelike;
            Ok(pg_date_text(self.year(), self.month() as u8, self.day() as u8))
        }
    }
    #[cfg(feature = "chrono")]
    impl PgRangeText for ::chrono::NaiveDateTime {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(super::pg_chrono::pg_datetime(*self, false))
        }
    }
    #[cfg(feature = "chrono")]
    impl PgRangeText for ::chrono::DateTime<::chrono::Utc> {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(super::pg_chrono::pg_datetime(self.naive_utc(), true))
        }
    }
    #[cfg(feature = "_time")]
    impl PgRangeText for ::time::Time {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(super::pg_time::pg_clock(*self))
        }
    }
    #[cfg(feature = "_time")]
    impl PgRangeText for ::time::Date {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(pg_date_text(self.year(), self.month() as u8, self.day()))
        }
    }
    #[cfg(feature = "_time")]
    impl PgRangeText for ::time::PrimitiveDateTime {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(super::pg_time::pg_datetime(*self, false))
        }
    }
    #[cfg(feature = "_time")]
    impl PgRangeText for ::time::OffsetDateTime {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(super::pg_time::pg_datetime(super::pg_time::utc(self)?, true))
        }
    }
    impl<T: crate::Enum> PgRangeText for T {
        fn pg_range_text(&self) -> Result<String, BoxDynError> {
            Ok(T::label(*self).to_string())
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

    pub(crate) fn format_pg_range<T: PgRangeText>(start: &Bound<T>, end: &Bound<T>) -> Result<String, BoxDynError> {
        let mut out = String::new();
        match start {
            Bound::Included(v) => {
                out.push('[');
                push_pg_range_bound(&mut out, &v.pg_range_text()?);
            }
            Bound::Excluded(v) => {
                out.push('(');
                push_pg_range_bound(&mut out, &v.pg_range_text()?);
            }
            Bound::Unbounded => out.push('('),
        }
        out.push(',');
        match end {
            Bound::Included(v) => {
                push_pg_range_bound(&mut out, &v.pg_range_text()?);
                out.push(']');
            }
            Bound::Excluded(v) => {
                push_pg_range_bound(&mut out, &v.pg_range_text()?);
                out.push(')');
            }
            Bound::Unbounded => out.push(')'),
        }
        Ok(out)
    }

    /// Marker for Postgres multirange wire serialization (`{[1,3),[5,8)}`), separate from `PgWire`
    /// so `Vec<PgRange<T>>` as a multirange (`"{...}"`) does not collide with `int4range[]`
    /// (`["[1,3)","[5,8)"]`). Blanket `Wire<M>` impls compose this over `Option` and `Vec`.
    #[doc(hidden)]
    pub struct PgMultirangeWire;

    #[doc(hidden)]
    pub fn pg_multirange_wire<T: Wire<PgMultirangeWire>, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
        value.serialize_wire(serializer)
    }

    /// An interval's months, days and microseconds as Postgres reads them in any session.
    pub(crate) fn interval_text((months, days, microseconds): (i32, i32, i64)) -> String {
        // What Postgres 17 and later hold `-infinity` as, whose parts it doesn't read back.
        if (months, days, microseconds) == (i32::MIN, i32::MIN, i64::MIN) {
            return "-infinity".into();
        }
        let abs = microseconds.unsigned_abs();
        // Explicit signs on every component ensure Postgres parses each part with its own sign
        // under every IntervalStyle (including `sql_standard`).
        let sign = if microseconds < 0 { "-" } else { "+" };
        let (secs, us) = (abs / 1_000_000, abs % 1_000_000);
        format!("{months:+} mons {days:+} days {sign}{}:{:02}:{:02}.{us:06}", secs / 3600, secs / 60 % 60, secs % 60)
    }

    /// The types each driver's queries have of their own, of the same fields ([`crate::pg_types`]).
    macro_rules! pg_values {
        ($driver:ident, $($types:tt)*) => {
            mod $driver {
                use super::*;
                use $($types)*::{PgBox, PgCircle, PgCube, PgInterval, PgLSeg, PgLine, PgMoney, PgPath, PgPoint, PgPolygon, PgRange};
                #[cfg(any(feature = "chrono", feature = "_time"))]
                use $($types)*::PgTimeTz;

                impl Wire<PgWire> for PgInterval {
                    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                        serializer.serialize_str(&interval_text((self.months, self.days, self.microseconds)))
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

                #[cfg(feature = "chrono")]
                impl Wire<PgWire> for PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset> {
                    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                        serializer.serialize_str(&self.pg_range_text().map_err(serde::ser::Error::custom)?)
                    }
                }

                #[cfg(feature = "_time")]
                impl Wire<PgWire> for PgTimeTz<::time::Time, ::time::UtcOffset> {
                    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                        serializer.serialize_str(&self.pg_range_text().map_err(serde::ser::Error::custom)?)
                    }
                }

                impl PgRangeText for PgMoney {
                    fn pg_range_text(&self) -> Result<String, BoxDynError> {
                        let abs = self.0.unsigned_abs();
                        let sign = if self.0 < 0 { "-" } else { "" };
                        Ok(format!("{sign}{}.{:02}", abs / 100, abs % 100))
                    }
                }

                #[cfg(feature = "chrono")]
                impl PgRangeText for PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset> {
                    fn pg_range_text(&self) -> Result<String, BoxDynError> {
                        let mut out = super::pg_chrono::pg_clock(self.time);
                        push_pg_offset(&mut out, self.offset.local_minus_utc());
                        Ok(out)
                    }
                }

                #[cfg(feature = "_time")]
                impl PgRangeText for PgTimeTz<::time::Time, ::time::UtcOffset> {
                    fn pg_range_text(&self) -> Result<String, BoxDynError> {
                        let mut out = super::pg_time::pg_clock(self.time);
                        push_pg_offset(&mut out, self.offset.whole_seconds());
                        Ok(out)
                    }
                }

                impl<T: PgRangeText> Wire<PgWire> for PgRange<T> {
                    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                        serializer.serialize_str(&format_pg_range(&self.start, &self.end).map_err(serde::ser::Error::custom)?)
                    }
                }

                impl<T: PgRangeText> Wire<PgMultirangeWire> for Vec<PgRange<T>> {
                    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                        let mut out = String::from("{");
                        for (i, r) in self.iter().enumerate() {
                            if i > 0 {
                                out.push(',');
                            }
                            out.push_str(&format_pg_range(&r.start, &r.end).map_err(serde::ser::Error::custom)?);
                        }
                        out.push('}');
                        serializer.serialize_str(&out)
                    }
                }
            }
        };
    }
    #[cfg(feature = "_sqlx")]
    pg_values!(of_sqlx, crate::sqlx::postgres::types);
    pg_values!(of_reylo, crate::pg_types);

    /// An `hstore`, as tokio-postgres's queries take one.
    impl Wire<PgWire> for std::collections::HashMap<String, Option<String>> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&hstore_text(self))
        }
    }

    fn hstore_text<'a>(pairs: impl IntoIterator<Item = (&'a String, &'a Option<String>)>) -> String {
        let mut out = String::new();
        for (i, (k, v)) in pairs.into_iter().enumerate() {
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
        out
    }

    /// The rest of sqlx's own, for which tokio-postgres's queries take a plain id, map or text.
    #[cfg(feature = "_sqlx")]
    mod sqlx_only {
        use super::*;
        use crate::sqlx::postgres::types::{Oid, PgHstore, PgLQuery, PgLTree};

        impl Wire<PgWire> for Oid {
            fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_u32(self.0)
            }
        }

        impl Wire<PgWire> for PgHstore {
            fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&hstore_text(&self.0))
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

        impl PgRangeText for Oid { fn pg_range_text(&self) -> Result<String, BoxDynError> { Ok(self.0.to_string()) } }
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

    impl Wire<PgOidVectorWire> for Vec<u32> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&self.iter().map(u32::to_string).collect::<Vec<_>>().join(" "))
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
pub(crate) use pg_types::interval_text;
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

/// A float goes as text: MySQL's JSON reader takes a number of 16 digits for a double beside it, where `json_table`
/// reads the same digits in a string as the nearest one.
impl Wire<MysqlWire> for f32 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if !v.is_finite() {
            return Err(serde::ser::Error::custom(format!("{v} is no MySQL float: MySQL holds finite floats alone")));
        }
        // Its own shortest digits, read as a double, are past the largest float: `3.4028235e38`.
        serializer.collect_str(&format_args!("{:e}", f64::from(v)))
    }
}

impl Wire<MysqlWire> for f64 {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = *self;
        if !v.is_finite() {
            return Err(serde::ser::Error::custom(format!("{v} is no MySQL double: MySQL holds finite floats alone")));
        }
        serializer.collect_str(&format_args!("{v:e}"))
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

    fn datetime<S: Serializer>(v: NaiveDateTime, utc: bool, serializer: S) -> Result<S::Ok, S::Error> {
        // Chrono's leap marker would be an invalid fractional second in the MySQL binary protocol.
        if v.nanosecond() >= 1_000_000_000 {
            return Err(serde::ser::Error::custom("MySQL cannot store a leap second"));
        }
        serializer.serialize_str(&mysql_datetime_text(v.year(), v.month() as u8, v.day() as u8, v.hour() as u8, v.minute() as u8, v.second() as u8, v.nanosecond(), utc))
    }

    impl Wire<MysqlWire> for NaiveDate {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&format!("{:04}-{:02}-{:02}", self.year(), self.month(), self.day()))
        }
    }

    impl Wire<MysqlWire> for NaiveDateTime {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            datetime(*self, false, serializer)
        }
    }

    impl Wire<MysqlWire> for DateTime<Utc> {
        fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            datetime(self.naive_utc(), true, serializer)
        }
    }
}

#[cfg(feature = "_time")]
mod mysql_time {
    use super::*;
    use ::time::{Date, OffsetDateTime, PrimitiveDateTime};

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
            let u = super::pg_time::utc(self).map_err(serde::ser::Error::custom)?;
            let (d, t) = (u.date(), u.time());
            serializer.serialize_str(&mysql_datetime_text(d.year(), d.month() as u8, d.day(), t.hour(), t.minute(), t.second(), t.nanosecond(), true))
        }
    }
}

#[cfg(all(feature = "mysql", feature = "_sqlx"))]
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
        assert_eq!(serde_json::to_string(&MysqlFloat { bytes: vec![0xde, 0xad], x: -0.0, flag: true }).unwrap(), r#"{"bytes":"dead","x":"-0e0","flag":1}"#);
        assert_eq!(serde_json::to_string(&MysqlFloat { bytes: vec![], x: 1.5, flag: false }).unwrap(), r#"{"bytes":"","x":"1.5e0","flag":0}"#);
        assert!(serde_json::to_string(&MysqlFloat { bytes: vec![], x: f64::NAN, flag: false }).is_err());
        assert!(serde_json::to_string(&MysqlFloat { bytes: vec![], x: f64::INFINITY, flag: false }).is_err());
    }

    #[test]
    fn a_crates_own_rows_are_held_to_what_their_column_list_writes() {
        let rules = [("price", Rule::Fits(Limit::Digits { precision: 6, scale: 2 })), ("at", Rule::NotNull { optional: false }), ("at", Rule::Fits(Limit::Fraction(3)))];
        let sent = |rows: serde_json::Value| held_rows("orders", true, &Form::Any, &rules, &rows).0;
        let row = |price: &str, at: &str| serde_json::json!({ "price": price, "at": at });
        assert_eq!(sent(serde_json::json!([row("1.50", "23:59:59.999")])).unwrap(), r#"[{"price":"1.50","at":"23:59:59.999"}]"#);
        assert_eq!(sent(serde_json::json!([row("1.50", "00:00"), row("2", "23:59:59.9996")])).unwrap(), r#"[{"at":"00:00","price":"1.50"},{"at":"23:59:59.999","price":"2"}]"#);
        assert_eq!(sent(serde_json::json!([row("1.505", "00:00")])).unwrap_err(), "the parameter orders: the member price keeps 2 digits after the point, so 1.505 would be rounded");
        let one = held_rows("order", false, &Form::Any, &rules, &row("1", "23:59:59.9996")).0;
        assert_eq!(one.unwrap(), r#"{"at":"23:59:59.999","price":"1"}"#);
    }

    /// A level of JSON is a call of each check, so that one nested deep enough would overflow the stack.
    #[test]
    fn a_crates_own_value_is_checked_to_a_depth() {
        let nested = |levels: usize| RawValue::from_string(format!("{{\"v\":{}\"]\\\"[\"{}}}", "[".repeat(levels), "]".repeat(levels))).unwrap();
        let sent = |form: &Form, rules: &[(&str, Rule)], levels| held_rows("r", false, form, rules, &nested(levels)).0;
        let fits = || Rule::Fits(Limit::Length { most: 9, bytes: false });
        let text = || Rule::Text { limit: None, write: |text, _| Ok(text.to_owned()) };
        for (form, rule) in [(Form::Any, Some(fits())), (Form::Any, Some(text())), (Form::Fields(&[("v", Form::Array(&Form::Any))]), None)] {
            let rules: Vec<_> = rule.into_iter().map(|rule| ("v", rule)).collect();
            assert!(sent(&form, &rules, 100).is_ok());
            assert_eq!(sent(&form, &rules, 100_000).unwrap_err(), "the parameter r: the member v nests more than 127 levels");
        }
        // A member with nothing to check goes as it is.
        assert!(sent(&Form::Fields(&[("v", Form::Any)]), &[], 500).is_ok());
    }

    /// A member read as a `String` is written from one in a row of the crate's own too, as the generated row's is.
    #[cfg(all(feature = "postgres", feature = "mysql"))]
    #[test]
    fn a_crates_own_texts_are_written_as_the_database_reads_them() {
        use crate::text::{mysql_member, pg_member, Date, Decimal, Instant, Interval};
        let limit = Some(Limit::Fraction(0));
        let rules = [("span", Rule::Text { limit, write: pg_member::<Interval> }), ("day", Rule::Text { limit: None, write: pg_member::<Date> })];
        let sent = |rules: &[(&str, Rule)], row: serde_json::Value| held_rows("r", false, &Form::Any, rules, &row).0;
        // A negative duration has its sign in front, which Postgres reads on no part.
        assert_eq!(sent(&rules, serde_json::json!({ "span": "-PT1H0.9S", "day": "-000043-03-15" })).unwrap(), r#"{"day":"0044-03-15 BC","span":"+0 mons +0 days -1:00:00.000000"}"#);
        assert_eq!(sent(&rules, serde_json::json!({ "span": null, "day": ["2026-12-29", null, "+010000-01-01"] })).unwrap(), r#"{"day":["2026-12-29",null,"10000-01-01"],"span":null}"#);
        assert_eq!(sent(&rules, serde_json::json!({ "day": "tomorrow" })).unwrap_err(), r#"the parameter r: the member day can't be sent: "tomorrow" is no date, as 2026-12-29 is"#);
        assert!(sent(&rules, serde_json::json!({ "span": "PT1.5H" })).is_err());
        // The fraction a minute lends to is cut as the whole's, as the generated row's is, and a number is of seconds.
        assert_eq!(sent(&rules, serde_json::json!({ "span": ["PT1M-0.9S", "90.500000000", 1.5] })).unwrap(), r#"{"span":["+0 mons +0 days +0:00:59.000000","+0 mons +0 days +0:01:30.000000",1.0]}"#);
        let rules = [("at", Rule::Text { limit, write: mysql_member::<Instant<0>> }), ("n", Rule::Digits { narrows: false }), ("n", Rule::Text { limit: None, write: mysql_member::<Decimal> })];
        assert_eq!(sent(&rules, serde_json::json!({ "at": "2026-12-29T23:59:59.9-05:00", "n": 1.5 })).unwrap(), r#"{"at":"2026-12-30 04:59:59+00:00","n":"1.5"}"#);
        // MySQL would take one with no offset for the session's own time, and a date's text for another day.
        assert!(sent(&rules, serde_json::json!({ "at": "2026-12-29T23:00:00" })).is_err() && sent(&rules, serde_json::json!({ "n": "1,5" })).is_err());
    }

    #[test]
    fn a_crates_own_set_is_a_list_of_its_labels_or_their_text() {
        let sent = |rows: serde_json::Value| held_rows("shifts", true, &Form::Any, &[("days", Rule::Set(&["mon", "tue"]))], &rows).0;
        let row = |days: serde_json::Value| serde_json::json!({ "days": days });
        assert_eq!(sent(serde_json::json!([row(["tue", "mon"].into()), row("tue,mon".into()), row(serde_json::json!([])), row("".into()), row(().into())])).unwrap(), r#"[{"days":"tue,mon"},{"days":"tue,mon"},{"days":""},{"days":""},{"days":null}]"#);
        for (days, held) in [(serde_json::json!(["mon", "fri"]), "fri"), (serde_json::json!(["mon,tue"]), "mon,tue"), ("mon,fri".into(), "fri")] {
            assert_eq!(sent(serde_json::json!([row(days)])).unwrap_err(), format!("the parameter shifts: the member days is a SET of \"mon\", \"tue\", and holds {held:?}"));
        }
    }

    #[test]
    fn a_crates_own_number_goes_to_mysql_as_its_digits() {
        let rules = [("d", Rule::Digits { narrows: false }), ("d", Rule::Fits(Limit::Digits { precision: 20, scale: 18 }))];
        let sent = |rows: serde_json::Value| held_rows("rows", true, &Form::Any, &rules, &rows).0;
        assert_eq!(sent(serde_json::json!([{ "d": 0.9073038322028689, "n": 0.1 }, { "d": "0.5", "n": 1 }, { "d": null }])).unwrap(), r#"[{"d":"0.9073038322028689","n":0.1},{"d":"0.5","n":1},{"d":null}]"#);
        assert!(sent(serde_json::json!([{ "d": 1234.5 }])).unwrap_err().contains("too large"));
        // The largest FLOAT, from an f32's own digits and from a double's, one past it, which MySQL refuses, and one
        // a FLOAT(10,2) rounds from its own digits.
        for (digits, written) in [("3.4028235e+38", "3.4028234663852886e38"), ("3.4028234663852886e38", "3.4028234663852886e38"), ("1e39", "1e39"), ("0.015", "0.015")] {
            let row = RawValue::from_string(format!("[{{\"f\":{digits}}}]")).unwrap();
            let sent = held_rows("rows", true, &Form::Any, &[("f", Rule::Digits { narrows: true })], &row).0;
            assert_eq!(sent.unwrap(), format!("[{{\"f\":\"{written}\"}}]"));
        }
    }

    #[test]
    fn a_crates_own_rows_have_no_key_their_column_list_lacks() {
        const ADDRESS: Form = Form::Fields(&[("city", Form::Any), ("tags", Form::Any), ("cells", Form::Array(&Form::Any))]);
        let sent = |row: serde_json::Value| held_rows("people", true, &Form::Fields(&[("id", Form::Any), ("home", ADDRESS), ("past", Form::Array(&ADDRESS))]), &[], &[row]).0;
        // What a member of any other type holds is its own, as is a row value written as text.
        assert!(sent(serde_json::json!({ "id": { "any": 1 }, "home": { "city": "a", "tags": [{ "k": 1 }] }, "past": [null, "(b,)", { "city": "c" }] })).is_ok());
        assert_eq!(sent(serde_json::json!({ "id": 1, "nmae": "a" })).unwrap_err(), r#"the parameter people: row 1 has "nmae", which the column list doesn't name"#);
        assert_eq!(sent(serde_json::json!({ "id": 1, "past": [{ "city": "a" }, { "ctiy": "a" }] })).unwrap_err(), r#"the parameter people: the member past has "ctiy", which its type has no field for"#);
        // An array inside a row value is held as a member's own is.
        assert!(sent(serde_json::json!({ "home": { "cells": [["a"], [null]] }, "past": [[{ "cells": [] }], ["(b,,)"]] })).is_ok());
        assert_eq!(sent(serde_json::json!({ "past": [{ "cells": [[], []] }] })).unwrap_err(), "the parameter people: the member past holds a cells that can't be sent: a Postgres array can't keep an empty list inside another");
        assert!(sent(serde_json::json!({ "past": [[{ "city": "a" }], []] })).unwrap_err().contains("the member past can't be sent: a Postgres array has lists of one length"));
    }

    #[test]
    fn a_list_of_json_documents_keeps_each_one_that_is_a_list_or_a_null() {
        #[derive(Serialize)]
        struct Docs {
            #[serde(serialize_with = "pg_json_array_wire")]
            items: Option<Vec<Option<serde_json::Value>>>,
        }
        let sent = |items| serde_json::to_value(Docs { items }).unwrap()["items"].clone();
        let documents = [Some(serde_json::json!({ "a": "\"\\" })), None, Some(serde_json::json!([1, 2])), Some(serde_json::Value::Null)];
        assert_eq!(sent(Some(documents.to_vec())), r#"{"{\"a\":\"\\\"\\\\\"}",NULL,"[1,2]","null"}"#);
        assert_eq!((sent(Some(vec![])), sent(None)), ("{}".into(), serde_json::Value::Null));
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

    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    #[test]
    fn postgres_special_types_serialize_as_postgres_text() {
        use crate::sqlx::postgres::types::{Oid, PgBox, PgCircle, PgHstore, PgInterval, PgLSeg, PgLine, PgMoney, PgPath, PgPoint, PgPolygon};

        #[derive(Serialize)]
        struct All {
            #[serde(serialize_with = "pg_wire")]
            interval: PgInterval,
            #[serde(serialize_with = "pg_wire")]
            before: PgInterval,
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
            before: PgInterval { months: i32::MIN, days: i32::MIN, microseconds: i64::MIN },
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
        assert_eq!(got["before"], "-infinity");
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

    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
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

    /// A time inside a `::rows(…)` parameter is written as the microsecond sqlx binds for it alone: a
    /// Postgres timestamp's whole microseconds from 2000-01-01, cut toward zero, and any other time's
    /// fraction cut off, never the nanoseconds the database would round.
    #[cfg(all(feature = "chrono", feature = "postgres"))]
    #[test]
    fn chrono_times_are_written_as_the_microsecond_sqlx_binds() {
        use crate::pg_types::PgRange;
        use ::chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
        use std::ops::Bound;

        let at = |y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, ns: u32| -> NaiveDateTime { NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_nano_opt(h, mi, s, ns).unwrap() };
        let pg = |v: &NaiveDateTime| serde_json::to_value(WireRef(v, PhantomData::<PgWire>)).unwrap();
        let pg_utc = |v: &NaiveDateTime| serde_json::to_value(WireRef(&Utc.from_utc_datetime(v), PhantomData::<PgWire>)).unwrap();
        let my = |v: &NaiveDateTime| serde_json::to_value(WireRef(v, PhantomData::<MysqlWire>)).unwrap();
        // After 2000 the fraction is cut off; before it, a part of a microsecond is the microsecond after.
        let after = at(2026, 10, 15, 12, 34, 56, 123_456_789);
        assert_eq!((pg(&after), pg_utc(&after), my(&after)), ("2026-10-15 12:34:56.123456".into(), "2026-10-15 12:34:56.123456+00".into(), "2026-10-15 12:34:56.123456".into()));
        // Cut, never rounded, so a timestamp(3) column rounds it once, as it rounds the bound value: .123.
        assert_eq!(pg(&at(2026, 10, 15, 12, 34, 56, 123_499_999)), serde_json::Value::from("2026-10-15 12:34:56.123499"));
        let before = at(1999, 6, 1, 0, 0, 0, 500);
        assert_eq!((pg(&before), pg_utc(&before), my(&before)), ("1999-06-01 00:00:00.000001".into(), "1999-06-01 00:00:00.000001+00".into(), "1999-06-01 00:00:00".into()));
        let edge = at(1999, 12, 31, 23, 59, 59, 999_999_999);
        assert_eq!((pg(&edge), pg_utc(&edge), my(&edge)), ("2000-01-01 00:00:00".into(), "2000-01-01 00:00:00+00".into(), "1999-12-31 23:59:59.999999".into()));
        // A value already in microseconds is written as it is, BC included.
        let exact = at(-43, 3, 15, 12, 0, 0, 500_000_000);
        assert_eq!(pg(&exact), serde_json::Value::from("0044-03-15 12:00:00.5 BC"));
        let clock = NaiveTime::from_hms_nano_opt(23, 59, 59, 999_999_999).unwrap();
        assert_eq!(serde_json::to_value(WireRef(&clock, PhantomData::<PgWire>)).unwrap(), "23:59:59.999999");
        let leap = NaiveTime::from_hms_nano_opt(23, 59, 59, 1_000_000_000).unwrap();
        assert_eq!(serde_json::to_value(WireRef(&leap, PhantomData::<PgWire>)).unwrap(), "24:00:00");
        let span = PgRange { start: Bound::Included(clock), end: Bound::Excluded(leap) };
        assert_eq!(serde_json::to_value(WireRef(&span, PhantomData::<PgWire>)).unwrap(), "[23:59:59.999999,24:00:00)");
        let leap_day = NaiveDate::from_ymd_opt(2016, 12, 31).unwrap().and_time(leap);
        assert!(serde_json::to_value(WireRef(&leap_day, PhantomData::<MysqlWire>)).unwrap_err().to_string().contains("leap second"));
        assert!(serde_json::to_value(WireRef(&leap_day.and_utc(), PhantomData::<MysqlWire>)).unwrap_err().to_string().contains("leap second"));
        assert_eq!(pg(&NaiveDate::MAX.and_time(leap)), format!("{}-01-01 00:00:00", ::chrono::Datelike::year(&NaiveDate::MAX) + 1));
        let range = PgRange { start: Bound::Included(edge), end: Bound::Excluded(after) };
        assert_eq!(serde_json::to_value(WireRef(&range, PhantomData::<PgWire>)).unwrap(), "[\"2000-01-01 00:00:00\",\"2026-10-15 12:34:56.123456\")");
    }

    #[cfg(all(feature = "_time", feature = "postgres"))]
    #[test]
    fn time_crate_times_are_written_as_the_microsecond_sqlx_binds() {
        use crate::pg_types::PgRange;
        use ::time::{Date, Month, PrimitiveDateTime, Time};
        use std::ops::Bound;

        let at = |y: i32, mo: Month, d: u8, h: u8, mi: u8, s: u8, ns: u32| -> PrimitiveDateTime { Date::from_calendar_date(y, mo, d).unwrap().with_time(Time::from_hms_nano(h, mi, s, ns).unwrap()) };
        let pg = |v: &PrimitiveDateTime| serde_json::to_value(WireRef(v, PhantomData::<PgWire>)).unwrap();
        let pg_utc = |v: &PrimitiveDateTime| serde_json::to_value(WireRef(&v.assume_utc(), PhantomData::<PgWire>)).unwrap();
        let my = |v: &PrimitiveDateTime| serde_json::to_value(WireRef(v, PhantomData::<MysqlWire>)).unwrap();
        let after = at(2026, Month::October, 15, 12, 34, 56, 123_456_789);
        assert_eq!((pg(&after), pg_utc(&after), my(&after)), ("2026-10-15 12:34:56.123456".into(), "2026-10-15 12:34:56.123456+00".into(), "2026-10-15 12:34:56.123456".into()));
        assert_eq!(pg(&at(2026, Month::October, 15, 12, 34, 56, 123_499_999)), serde_json::Value::from("2026-10-15 12:34:56.123499"));
        let before = at(1999, Month::June, 1, 0, 0, 0, 500);
        assert_eq!((pg(&before), pg_utc(&before), my(&before)), ("1999-06-01 00:00:00.000001".into(), "1999-06-01 00:00:00.000001+00".into(), "1999-06-01 00:00:00".into()));
        let edge = at(1999, Month::December, 31, 23, 59, 59, 999_999_999);
        assert_eq!((pg(&edge), pg_utc(&edge), my(&edge)), ("2000-01-01 00:00:00".into(), "2000-01-01 00:00:00+00".into(), "1999-12-31 23:59:59.999999".into()));
        let exact = at(-43, Month::March, 15, 12, 0, 0, 500_000_000);
        assert_eq!(pg(&exact), serde_json::Value::from("0044-03-15 12:00:00.5 BC"));
        let clock = Time::from_hms_nano(23, 59, 59, 999_999_999).unwrap();
        assert_eq!(serde_json::to_value(WireRef(&clock, PhantomData::<PgWire>)).unwrap(), "23:59:59.999999");
        let range = PgRange { start: Bound::Included(edge.assume_utc()), end: Bound::Unbounded };
        assert_eq!(serde_json::to_value(WireRef(&range, PhantomData::<PgWire>)).unwrap(), "[\"2000-01-01 00:00:00+00\",)");
        let span = PgRange::from(clock..);
        assert_eq!(serde_json::to_value(WireRef(&span, PhantomData::<PgWire>)).unwrap(), "[23:59:59.999999,)");
    }

    #[cfg(all(feature = "_time", feature = "postgres"))]
    #[test]
    fn utc_overflow_is_a_serialization_error_in_standalone_and_range_fields() {
        use crate::pg_types::PgRange;
        use ::time::{PrimitiveDateTime, UtcOffset};

        for (local, hour) in [(PrimitiveDateTime::MAX, -1), (PrimitiveDateTime::MIN, 1)] {
            let instant = local.assume_offset(UtcOffset::from_hms(hour, 0, 0).unwrap());
            let range = PgRange::from(instant..);
            for result in [
                serde_json::to_value(WireRef(&instant, PhantomData::<PgWire>)),
                serde_json::to_value(WireRef(&instant, PhantomData::<MysqlWire>)),
                serde_json::to_value(WireRef(&range, PhantomData::<PgWire>)),
                serde_json::to_value(WireRef(&vec![range], PhantomData::<PgMultirangeWire>)),
            ] {
                assert!(result.unwrap_err().to_string().contains("outside time's range in UTC"));
            }
        }
    }

    #[cfg(feature = "_time")]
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

    /// A MySQL insert names the columns its rows give, the same ones in each.
    #[cfg(feature = "_sqlx")]
    #[test]
    fn an_insert_leaves_out_the_columns_its_rows_do() {
        let sql = "insert into t (`id`, `role`, `note`) select r.`id`, r.`role`, r.`note` from json_table(?, '$[*]' columns (`id` int path '$.id')) as r";
        let lists: &[(usize, usize, &[&str])] = &[(44, 70, &["r.`id`", "r.`role`", "r.`note`"]), (15, 35, &["`id`", "`role`", "`note`"])];
        for (start, end, entries) in lists {
            assert_eq!(sql[*start..*end], entries.join(", "));
        }
        let insert = Insert { name: "rows", many: true, members: &[("id", false), ("role", true), ("note", true)], lists };
        let sent = |rows: serde_json::Value| insert.sql(sql, &json_text(&rows)).map_err(|e| e.to_string());
        assert_eq!(sent(serde_json::json!([])).unwrap(), sql);
        assert_eq!(sent(serde_json::json!([{ "id": 1, "role": "a", "note": null }])).unwrap(), sql);
        let without = sent(serde_json::json!([{ "id": 1, "note": "x" }, { "note": null, "id": 2 }])).unwrap();
        assert!(without.starts_with("insert into t (`id`, `note`) select r.`id`, r.`note` from json_table(?,"), "{without}");
        let uneven = sent(serde_json::json!([{ "id": 1 }, { "id": 2, "role": "a" }])).unwrap_err();
        assert!(uneven.contains("the parameter rows: row 2 gives role, which row 1 leaves out."), "{uneven}");
        let bare = Insert { name: "row", many: false, members: &[("role", true)], lists: &[(15, 21, &["`role`"])] };
        let none = bare.sql("insert into t (`role`) select 1", &json_text(&serde_json::json!({}))).unwrap_err().to_string();
        assert!(none.contains("the parameter row: every member is left out"), "{none}");
    }
}
