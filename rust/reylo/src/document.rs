//! JSON a statement builds out of SQL values, each read as a column of its type is.
//!
//! A database writes most values inside a document in a form of its own: Postgres a `timestamptz` with
//! a `T`, a `numeric` as a number of any digits and a range as its text, MySQL a `BLOB` as base64 and a
//! truth value as `true` or `1`. serde's own readers would round the decimal, refuse the bytes and know
//! nothing of the range. So a module names a reader for each value a document holds, made of the ones
//! here, and [`Document`] is the column read through it: the JSON is read once, and a value its Rust type
//! can't hold is an error that says where it stands.

use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

/// Reads one value of a document `DB` wrote.
pub trait Read<DB> {
    type Value;
    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<Self::Value, D::Error>;
}

/// Reads a value from the text `DB` writes for it, a JSON number's or `true` too: none where the value
/// can't hold it exactly.
pub trait Text<DB> {
    type Value;
    fn read(text: &str) -> Option<Self::Value>;
}

/// How a statement reads a value as its text, for the error of one a Rust type can't hold.
pub trait Writer {
    const AS_TEXT: &'static str;
}

/// The databases, each a type that no value has: a document is one database's, whichever driver it comes through.
pub enum Postgres {}
pub enum MySql {}
pub enum Sqlite {}
pub enum SqlServer {}

impl Writer for Postgres {
    const AS_TEXT: &'static str = "x::text";
}
impl Writer for MySql {
    const AS_TEXT: &'static str = "cast(x as char)";
}
impl Writer for Sqlite {
    const AS_TEXT: &'static str = "cast(x as text)";
}
impl Writer for SqlServer {
    const AS_TEXT: &'static str = "cast(x as nvarchar(max))";
}

/// Where a value stands in its document, as `posts[3].at`.
pub struct At<'a>(Option<(&'a At<'a>, Step<'a>)>);

enum Step<'a> {
    Key(&'a str),
    Item(usize),
}

impl fmt::Display for At<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            None => Ok(()),
            Some((At(None), Step::Key(key))) => write!(f, "{key}"),
            Some((parent, Step::Key(key))) => write!(f, "{parent}.{key}"),
            Some((parent, Step::Item(at))) => write!(f, "{parent}[{at}]"),
        }
    }
}

/// ` at posts[3].at`, or nothing for the document itself.
struct There<'a>(&'a At<'a>);

impl fmt::Display for There<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 .0.is_some() { write!(f, " at {}", self.0) } else { Ok(()) }
    }
}

/// A column of JSON the statement builds, read by `R`.
pub struct Document<DB, R: Read<DB>>(pub R::Value);

impl<DB, R: Read<DB>> Document<DB, R> {
    #[cfg(any(feature = "_sqlx", feature = "tokio_postgres_0_7", feature = "tiberius_0_13"))]
    pub(crate) fn parse(json: &str) -> Result<Self, crate::BoxError> {
        let mut read = serde_json::Deserializer::from_str(json);
        let value = R::read(&mut read, &At(None)).and_then(|value| read.end().map(|()| value));
        value.map(Document).map_err(|e| unplaced(&e.to_string()).into())
    }
}

/// An error of serde_json's without the line and the column it ends with, where the place in the document says more.
fn unplaced(error: &str) -> &str {
    let placed = |at: &str| at.split(" column ").all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    error.rfind(" at line ").filter(|at| placed(&error[at + 9..])).map_or(error, |at| &error[..at])
}

/// Reads a value by `R` at a place of the document.
struct Seed<'a, DB, R>(&'a At<'a>, PhantomData<(DB, R)>);

impl<'de, DB, R: Read<DB>> DeserializeSeed<'de> for Seed<'_, DB, R> {
    type Value = R::Value;
    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<R::Value, D::Error> {
        R::read(json, self.0)
    }
}

/// A value that isn't a list or an object, read by `T` from its text.
pub struct Scalar<T>(PhantomData<T>);

impl<DB: Writer, T: Text<DB>> Read<DB> for Scalar<T> {
    type Value = T::Value;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<T::Value, D::Error> {
        let json = <&'de RawValue>::deserialize(json)?.get();
        let text = match json.as_bytes()[0] {
            b'"' if !json.contains('\\') => Cow::Borrowed(&json[1..json.len() - 1]),
            b'"' => Cow::Owned(serde_json::from_str::<String>(json).map_err(|e| D::Error::custom(format_args!("the JSON{} is no text: {}", There(at), unplaced(&e.to_string()))))?),
            b'{' | b'[' | b'n' => return Err(D::Error::custom(format_args!("the JSON{} is {}, where {} is read", There(at), kind(json), type_name::<T::Value>()))),
            _ => Cow::Borrowed(json),
        };
        T::read(&text).ok_or_else(|| {
            let shown: String = text.chars().take(80).collect();
            let more = if shown.len() < text.len() { "…" } else { "" };
            D::Error::custom(format_args!("the JSON{} holds {shown:?}{more}, which {} can't: write it as text (`{}`) to keep it", There(at), type_name::<T::Value>(), DB::AS_TEXT))
        })
    }
}

fn kind(json: &str) -> &'static str {
    match json.as_bytes()[0] {
        b'{' => "an object",
        b'[' => "a list",
        _ => "null",
    }
}

/// A type as a crate writes it, `PgRange<Date>`, without the modules it stands in.
fn type_name<T>() -> String {
    let mut name = String::new();
    for part in std::any::type_name::<T>().split_inclusive(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | ':')) {
        name.push_str(part.rsplit("::").next().unwrap_or(part));
    }
    name
}

/// A value that may be null.
pub struct Maybe<R>(PhantomData<R>);

impl<DB, R: Read<DB>> Read<DB> for Maybe<R> {
    type Value = Option<R::Value>;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<Self::Value, D::Error> {
        struct Null<'a, DB, R>(Seed<'a, DB, R>);
        impl<'de, DB, R: Read<DB>> Visitor<'de> for Null<'_, DB, R> {
            type Value = Option<R::Value>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a value{}", There(self.0 .0))
            }
            fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_some<D: Deserializer<'de>>(self, json: D) -> Result<Self::Value, D::Error> {
                self.0.deserialize(json).map(Some)
            }
        }
        json.deserialize_option(Null::<DB, R>(Seed(at, PhantomData)))
    }
}

/// A list of values, each read by `R`.
pub struct List<R>(PhantomData<R>);

impl<DB, R: Read<DB>> Read<DB> for List<R> {
    type Value = Vec<R::Value>;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<Self::Value, D::Error> {
        struct Items<'a, DB, R>(&'a At<'a>, PhantomData<(DB, R)>);
        impl<'de, DB, R: Read<DB>> Visitor<'de> for Items<'_, DB, R> {
            type Value = Vec<R::Value>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a list{}", There(self.0))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut json: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = json.next_element_seed(Seed::<DB, R>(&At(Some((self.0, Step::Item(items.len())))), PhantomData))? {
                    items.push(item);
                }
                Ok(items)
            }
        }
        json.deserialize_seq(Items::<DB, R>(at, PhantomData))
    }
}

/// What an array of any number of dimensions holds: a list of the next one, or a value read by `R`, which is no
/// list itself.
pub struct Nested<R>(PhantomData<R>);

impl<DB, R: Read<DB>> Read<DB> for Nested<R> {
    type Value = crate::Nested<R::Value>;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<Self::Value, D::Error> {
        let json = <&'de RawValue>::deserialize(json)?.get();
        let mut read = serde_json::Deserializer::from_str(json);
        let value = if json.starts_with('[') { List::<Self>::read(&mut read, at).map(crate::Nested::List) } else { R::read(&mut read, at).map(crate::Nested::Item) };
        value.map_err(|e| D::Error::custom(unplaced(&e.to_string())))
    }
}

/// A list whose every position has a type of its own, read by a tuple of the positions' readers.
struct Positions<'a, DB, T>(&'a At<'a>, PhantomData<(DB, T)>);

macro_rules! tuples {
    ($(($($R:ident $at:tt),+))*) => {$(
        impl<DB, $($R: Read<DB>),+> Read<DB> for ($($R,)+) {
            type Value = ($($R::Value,)+);

            fn read<'de, Json: Deserializer<'de>>(json: Json, at: &At<'_>) -> Result<Self::Value, Json::Error> {
                json.deserialize_seq(Positions::<DB, Self>(at, PhantomData))
            }
        }

        impl<'de, DB, $($R: Read<DB>),+> Visitor<'de> for Positions<'_, DB, ($($R,)+)> {
            type Value = ($($R::Value,)+);
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a list of {}{}", [$($at),+].len(), There(self.0))
            }
            fn visit_seq<Json: SeqAccess<'de>>(self, mut json: Json) -> Result<Self::Value, Json::Error> {
                let items = ($(json.next_element_seed(Seed::<DB, $R>(&At(Some((self.0, Step::Item($at)))), PhantomData))?.ok_or_else(|| Json::Error::invalid_length($at, &self))?,)+);
                match json.next_element::<IgnoredAny>()? {
                    None => Ok(items),
                    Some(_) => Err(Json::Error::invalid_length([$($at),+].len() + 1, &self)),
                }
            }
        }
    )*};
}
tuples! {
    (A 0)
    (A 0, B 1)
    (A 0, B 1, C 2)
    (A 0, B 1, C 2, D 3)
    (A 0, B 1, C 2, D 3, E 4)
    (A 0, B 1, C 2, D 3, E 4, F 5)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11)
}

/// A key as it is in the JSON, borrowed where it has no escape.
struct Key<'de>(Cow<'de, str>);

impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(json: D) -> Result<Self, D::Error> {
        struct Name;
        impl<'de> Visitor<'de> for Name {
            type Value = Key<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a key")
            }
            fn visit_borrowed_str<E: Error>(self, key: &'de str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Borrowed(key)))
            }
            fn visit_str<E: Error>(self, key: &str) -> Result<Key<'de>, E> {
                Ok(Key(Cow::Owned(key.to_owned())))
            }
        }
        json.deserialize_str(Name)
    }
}

/// An object of any keys, each value read by `R`. A key it holds twice is the last one's.
pub struct Keyed<R>(PhantomData<R>);

impl<DB, R: Read<DB>> Read<DB> for Keyed<R> {
    type Value = BTreeMap<String, R::Value>;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<Self::Value, D::Error> {
        struct Entries<'a, DB, R>(&'a At<'a>, PhantomData<(DB, R)>);
        impl<'de, DB, R: Read<DB>> Visitor<'de> for Entries<'_, DB, R> {
            type Value = BTreeMap<String, R::Value>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "an object{}", There(self.0))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut json: A) -> Result<Self::Value, A::Error> {
                let mut entries = BTreeMap::new();
                while let Some(key) = json.next_key::<String>()? {
                    let value = json.next_value_seed(Seed::<DB, R>(&At(Some((self.0, Step::Key(&key)))), PhantomData))?;
                    entries.insert(key, value);
                }
                Ok(entries)
            }
        }
        json.deserialize_map(Entries::<DB, R>(at, PhantomData))
    }
}

/// A module's struct of the fields an object has, which reads each by its key.
pub trait Object<DB>: Sized {
    fn read<'de, A: MapAccess<'de>>(json: Fields<'_, 'de, A>) -> Result<Self, A::Error>;
}

/// An object read as the struct `T`.
pub struct Built<T>(PhantomData<T>);

impl<DB, T: Object<DB>> Read<DB> for Built<T> {
    type Value = T;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<T, D::Error> {
        struct Entries<'a, DB, T>(&'a At<'a>, PhantomData<(DB, T)>);
        impl<'de, DB, T: Object<DB>> Visitor<'de> for Entries<'_, DB, T> {
            type Value = T;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "an object{}", There(self.0))
            }
            fn visit_map<A: MapAccess<'de>>(self, json: A) -> Result<T, A::Error> {
                T::read(Fields { json, at: self.0, of: PhantomData })
            }
        }
        json.deserialize_map(Entries::<DB, T>(at, PhantomData))
    }
}

/// The entries of an object, one at a time.
pub struct Fields<'a, 'de, A> {
    json: A,
    at: &'a At<'a>,
    of: PhantomData<&'de ()>,
}

impl<'de, A: MapAccess<'de>> Fields<'_, 'de, A> {
    pub fn key(&mut self) -> Result<Option<Cow<'de, str>>, A::Error> {
        Ok(self.json.next_key::<Key<'de>>()?.map(|key| key.0))
    }

    /// The value of `key`, the last one [`Fields::key`] gave.
    pub fn value<DB, R: Read<DB>>(&mut self, key: &str) -> Result<R::Value, A::Error> {
        self.json.next_value_seed(Seed::<DB, R>(&At(Some((self.at, Step::Key(key)))), PhantomData))
    }

    /// Passes over the value of a key the statement had none of when it was analyzed.
    pub fn skip(&mut self) -> Result<(), A::Error> {
        self.json.next_value::<IgnoredAny>().map(drop)
    }

    /// The value read for `key`, which every such object has.
    pub fn held<T>(&self, value: Option<T>, key: &str) -> Result<T, A::Error> {
        value.ok_or_else(|| A::Error::custom(format_args!("the JSON{} has no key {key:?}", There(self.at))))
    }
}

/// JSON of no type the statement gives, as it stands.
pub struct Any;

impl<DB> Read<DB> for Any {
    type Value = serde_json::Value;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<serde_json::Value, D::Error> {
        <Typed<serde_json::Value> as Read<DB>>::read(json, at)
    }
}

/// JSON that was JSON before the statement built its document, as its schema's type `T`.
pub struct Typed<T>(PhantomData<T>);

impl<DB, T: serde::de::DeserializeOwned> Read<DB> for Typed<T> {
    type Value = T;

    fn read<'de, D: Deserializer<'de>>(json: D, at: &At<'_>) -> Result<T, D::Error> {
        T::deserialize(json).map_err(|e| D::Error::custom(format_args!("the JSON{}: {}", There(at), unplaced(&e.to_string()))))
    }
}

macro_rules! parsed {
    ($($(#[$on:meta])* $ty:ty),* $(,)?) => {$(
        $(#[$on])*
        impl<DB> Text<DB> for $ty {
            type Value = Self;
            fn read(text: &str) -> Option<Self> {
                text.parse().ok()
            }
        }
    )*};
}
// A `Number` is an integer or a float, as the one it is written as.
parsed!(i8, i16, i32, i64, u8, u16, u32, serde_json::Number);

#[cfg(feature = "uuid")]
impl<DB> Text<DB> for ::uuid::Uuid {
    type Value = Self;
    fn read(text: &str) -> Option<Self> {
        ::uuid::Uuid::try_parse(text).ok()
    }
}

impl<DB> Text<DB> for String {
    type Value = Self;
    fn read(text: &str) -> Option<Self> {
        Some(text.to_owned())
    }
}

/// What a function that returns nothing gives, as `pg_notify` does, which Postgres writes as empty text.
impl<DB> Text<DB> for () {
    type Value = Self;
    fn read(text: &str) -> Option<Self> {
        text.is_empty().then_some(())
    }
}

/// A float as a database writes one: digits, which past every float of its width are no value of it, or the
/// words Postgres writes. SQLite writes its infinities `9.0e+999`.
macro_rules! floats {
    ($($ty:ty),*) => {$(
        impl<DB> Text<DB> for $ty {
            type Value = Self;
            fn read(text: &str) -> Option<Self> {
                let spelled = matches!(text, "NaN" | "Infinity" | "-Infinity") || text.ends_with("e+999");
                text.parse().ok().filter(|read: &$ty| spelled || read.is_finite())
            }
        }
    )*};
}
floats!(f32, f64);

/// One of an enum's values.
pub struct Labelled<T>(PhantomData<T>);

impl<DB, T: crate::Enum> Text<DB> for Labelled<T> {
    type Value = T;
    fn read(text: &str) -> Option<T> {
        T::from_label(text)
    }
}

/// A MySQL SET's labels, each read as `T`.
pub struct Set<T>(PhantomData<T>);

impl<DB, T: Text<DB>> Text<DB> for Set<T> {
    type Value = Vec<T::Value>;
    fn read(text: &str) -> Option<Vec<T::Value>> {
        crate::structured::set_labels(text).map(T::read).collect()
    }
}

/// jiff's types, each through the `time` type of the same meaning, as a column's.
#[cfg(feature = "jiff")]
impl<DB, T: crate::jiff_codec::ViaTime> Text<DB> for crate::jiff_codec::Jiff<T>
where
    T::Time: Text<DB, Value = T::Time>,
{
    type Value = T;
    fn read(text: &str) -> Option<T> {
        T::from_time(<T::Time as Text<DB>>::read(text)?).ok()
    }
}

#[cfg(feature = "bigdecimal")]
impl<DB> Text<DB> for ::bigdecimal::BigDecimal {
    type Value = Self;
    fn read(text: &str) -> Option<Self> {
        text.parse().ok()
    }
}

/// Bytes from their digits in base 16.
#[cfg(feature = "postgres")]
fn hex(digits: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| char::from(b).to_digit(16);
    let pairs = digits.as_bytes().chunks(2);
    pairs.map(|pair| Some((digit(pair[0])? * 16 + digit(*pair.get(1)?)?) as u8)).collect()
}

/// Bytes from their digits in base 64, which MySQL breaks into lines.
#[cfg(any(feature = "mysql", feature = "tiberius_0_13"))]
fn base64_bytes(text: &str) -> Option<Vec<u8>> {
    let digits = text.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'=').map(|b| match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    });
    let digits = digits.collect::<Option<Vec<u8>>>()?;
    let groups = digits.chunks(4).map(|group| {
        let bits = group.iter().fold(0u32, |bits, digit| bits << 6 | u32::from(*digit)) << (6 * (4 - group.len()));
        bits.to_be_bytes()[1..].iter().copied().take(group.len() - 1).collect::<Vec<u8>>()
    });
    Some(groups.flatten().collect())
}

/// The dates and times of each crate from their ISO text.
#[cfg(all(any(feature = "postgres", feature = "mysql", feature = "tiberius_0_13"), any(feature = "chrono", feature = "_time")))]
macro_rules! moments {
    ($db:ty, |$parts:ident| $of:expr, $($ty:ty),* $(,)?) => {$(
        impl Text<$db> for $ty {
            type Value = Self;
            fn read(text: &str) -> Option<Self> {
                let $parts = crate::moment::iso(text)?;
                crate::moment::Moment::of($of)
            }
        }
    )*};
}

#[cfg(feature = "postgres")]
mod postgres {
    use super::{hex, Document, Postgres, Read, Text};
    use std::collections::HashMap;
    use crate::pg_binary::{json_payload, PgBinary};
    use crate::BoxError as BoxDynError;
    use serde::Deserialize;
    use std::marker::PhantomData;
    use std::ops::Bound;

    /// The types that read their own text.
    macro_rules! texts {
        ($($ty:ty),*) => {$(
            impl Text<Postgres> for $ty {
                type Value = Self;
                fn read(text: &str) -> Option<Self> {
                    text.parse().ok()
                }
            }
        )*};
    }

    impl<R: Read<Postgres>> PgBinary for Document<Postgres, R> {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Self::parse(std::str::from_utf8(json_payload(bytes))?)
        }
    }

    #[cfg(feature = "_sqlx")]
    mod on_sqlx {
        use super::{BoxDynError, Document, PgBinary, Postgres, Read, Text};
        use crate::pg_binary::unwrap_domain;
        use crate::sqlx::postgres::types::{Oid, PgHstore, PgLQuery, PgLTree};
        use crate::sqlx::postgres::{PgHasArrayType, PgTypeInfo, PgTypeKind, PgValueRef};
        use crate::sqlx::{Decode, Type, TypeInfo};

        impl<R: Read<Postgres>> Type<crate::sqlx::Postgres> for Document<Postgres, R> {
            fn type_info() -> PgTypeInfo {
                PgTypeInfo::with_oid(Oid(3802))
            }

            fn compatible(ty: &PgTypeInfo) -> bool {
                matches!(unwrap_domain(ty).name(), "JSON" | "JSONB")
            }
        }

        impl<R: Read<Postgres>> PgHasArrayType for Document<Postgres, R> {
            fn array_type_info() -> PgTypeInfo {
                PgTypeInfo::with_oid(Oid(3807))
            }

            fn array_compatible(ty: &PgTypeInfo) -> bool {
                matches!(unwrap_domain(ty).kind(), PgTypeKind::Array(element) if Self::compatible(element))
            }
        }

        impl<'r, R: Read<Postgres>> Decode<'r, crate::sqlx::Postgres> for Document<Postgres, R> {
            fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
                Self::decode_pg_binary(value.as_bytes()?, 0)
            }
        }

        texts!(PgLTree, PgLQuery);

        impl Text<Postgres> for Oid {
            type Value = Self;
            fn read(text: &str) -> Option<Self> {
                text.parse().ok().map(Oid)
            }
        }

        impl Read<Postgres> for super::Hstore<PgHstore> {
            type Value = PgHstore;
            fn read<'de, D: serde::Deserializer<'de>>(json: D, _: &super::super::At<'_>) -> Result<PgHstore, D::Error> {
                serde::Deserialize::deserialize(json).map(PgHstore)
            }
        }
    }

    texts!(bool, u64);
    #[cfg(feature = "ipnetwork")]
    texts!(::ipnetwork::IpNetwork);
    #[cfg(all(feature = "ipnetwork", feature = "sqlx_0_8"))]
    texts!(crate::sqlx::types::ipnetwork::IpNetwork);
    #[cfg(feature = "mac_address")]
    texts!(::mac_address::MacAddress);

    /// An address with no prefix is a host's, whose prefix Postgres leaves out.
    #[cfg(feature = "ipnet")]
    impl Text<Postgres> for ::ipnet::IpNet {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            text.parse().ok().or_else(|| text.parse::<std::net::IpAddr>().ok().map(Self::from))
        }
    }

    #[cfg(feature = "bit-vec")]
    macro_rules! bits {
        ($ty:ty) => {
            impl Text<Postgres> for $ty {
                type Value = Self;
                fn read(text: &str) -> Option<Self> {
                    text.bytes().all(|b| matches!(b, b'0' | b'1')).then(|| text.bytes().map(|b| b == b'1').collect())
                }
            }
        };
    }
    #[cfg(feature = "bit-vec")]
    bits!(::bit_vec::BitVec);
    #[cfg(all(feature = "bit-vec", feature = "sqlx_0_8"))]
    bits!(crate::sqlx::types::BitVec);

    #[cfg(feature = "rust_decimal")]
    impl Text<Postgres> for ::rust_decimal::Decimal {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            Self::from_str_exact(text).ok()
        }
    }

    /// Bytes in either form `bytea_output` picks: `\x` and base 16, or each byte as its character or,
    /// where it isn't printable, its three digits in base 8.
    impl Text<Postgres> for Vec<u8> {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            if let Some(digits) = text.strip_prefix("\\x") {
                return hex(digits);
            }
            let (mut rest, mut bytes) = (text.as_bytes(), Vec::with_capacity(text.len()));
            while let Some((&first, after)) = rest.split_first() {
                let (byte, after) = match after {
                    _ if first != b'\\' => (first, after),
                    [b'\\', after @ ..] => (b'\\', after),
                    [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', after @ ..] => ((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'), after),
                    _ => return None,
                };
                bytes.push(byte);
                rest = after;
            }
            Some(bytes)
        }
    }

    /// PostGIS's text of a geography, its EWKB in base 16.
    impl Text<Postgres> for crate::pg_codecs::PgGeography {
        type Value = Vec<u8>;
        fn read(text: &str) -> Option<Vec<u8>> {
            hex(text)
        }
    }

    /// The C locale's form, as `-$1,234.50`: another's says nowhere which character is its point.
    fn cents(text: &str) -> Option<i64> {
        let (minus, amount) = text.strip_prefix('-').map_or((false, text), |amount| (true, amount));
        let (whole, cents) = amount.strip_prefix('$')?.split_once('.')?;
        let digits: String = whole.split(',').chain([cents]).collect();
        if cents.len() != 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        format!("{}{digits}", if minus { "-" } else { "" }).parse().ok()
    }

    /// An interval's months, days and microseconds, in the session's `intervalstyle`, of the two Postgres and other clients read:
    /// `postgres`, as `1 year 2 mons -3 days +04:05:06.789`, and `iso_8601`, as `P1Y2M-3DT4H5M6.789S`.
    fn interval(text: &str) -> Option<(i32, i32, i64)> {
        let (mut months, mut days, mut micros) = (0i64, 0i64, 0i128);
        // Seconds with a fraction, as microseconds, whose sign a `-0.5` has and its `0` doesn't.
        let seconds = |text: &str| -> Option<i128> {
            let (minus, digits) = text.strip_prefix('-').map_or((false, text), |digits| (true, digits));
            let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
            let micros = whole.parse::<i128>().ok()?.checked_mul(1_000_000)? + i128::from(crate::moment::number(&format!("{fraction:0<6}"), 6)?);
            Some(if minus { -micros } else { micros })
        };
        match text {
            "infinity" => return Some((i32::MAX, i32::MAX, i64::MAX)),
            "-infinity" => return Some((i32::MIN, i32::MIN, i64::MIN)),
            _ => {}
        }
        if let Some(iso) = text.strip_prefix('P') {
            let (date, clock) = iso.split_once('T').unwrap_or((iso, ""));
            for (part, clock) in [(date, false), (clock, true)] {
                for field in part.split_inclusive(|c: char| c.is_ascii_uppercase()) {
                    let (number, unit) = field.split_at_checked(field.len() - 1)?;
                    match (unit, clock) {
                        ("Y", false) => months += number.parse::<i64>().ok()?.checked_mul(12)?,
                        ("M", false) => months += number.parse::<i64>().ok()?,
                        ("D", false) => days += number.parse::<i64>().ok()?,
                        ("H", true) => micros += number.parse::<i128>().ok()?.checked_mul(3_600_000_000)?,
                        ("M", true) => micros += number.parse::<i128>().ok()?.checked_mul(60_000_000)?,
                        ("S", true) => micros += seconds(number)?,
                        _ => return None,
                    }
                }
            }
        } else {
            let mut fields = text.split(' ');
            while let Some(field) = fields.next() {
                if let Some((hours, rest)) = field.split_once(':') {
                    let (minutes, rest) = rest.split_once(':')?;
                    let clock = i128::from(hours.trim_start_matches(['+', '-']).parse::<u64>().ok()?) * 3_600_000_000 + minutes.parse::<i128>().ok()? * 60_000_000 + seconds(rest)?;
                    micros += if hours.starts_with('-') { -clock } else { clock };
                    continue;
                }
                let number = field.parse::<i64>().ok()?;
                match fields.next()? {
                    "year" | "years" => months += number.checked_mul(12)?,
                    "mon" | "mons" => months += number,
                    "day" | "days" => days += number,
                    _ => return None,
                }
            }
        }
        Some((months.try_into().ok()?, days.try_into().ok()?, micros.try_into().ok()?))
    }

    /// An hstore is an object of its keys, each value text or null, as the driver's own type.
    pub struct Hstore<T>(PhantomData<T>);

    impl Read<Postgres> for Hstore<HashMap<String, Option<String>>> {
        type Value = HashMap<String, Option<String>>;
        fn read<'de, D: serde::Deserializer<'de>>(json: D, _: &super::At<'_>) -> Result<Self::Value, D::Error> {
            Deserialize::deserialize(json)
        }
    }

    /// pgvector's text of a vector, `[1,2.5,-3]`, as the crate's own type of its values `V`.
    pub struct Vector<T, V = f32>(PhantomData<(T, V)>);
    #[cfg(feature = "pgvector")]
    pub type HalfVector<T> = Vector<T, half::f16>;

    impl<T: From<Vec<V>>, V: Text<Postgres, Value = V>> Text<Postgres> for Vector<T, V> {
        type Value = T;
        fn read(text: &str) -> Option<T> {
            let values = text.strip_prefix('[')?.strip_suffix(']')?;
            values.split(',').map(V::read).collect::<Option<Vec<V>>>().map(T::from)
        }
    }

    /// A halfvec's text has the digits of each value as an `f32`, which holds every `f16`.
    #[cfg(feature = "pgvector")]
    impl Text<Postgres> for half::f16 {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            text.parse().ok().map(half::f16::from_f32)
        }
    }

    /// The bounds of a range's text from its start, and what follows it: `[2026-10-20,)`, `(1.50,2]`, a
    /// bound that has a comma, a space or a bracket in quotes, and an unbounded side with none. No
    /// `PgRange` is empty.
    #[allow(clippy::type_complexity)]
    fn bounds<T: Text<Postgres>>(text: &str) -> Option<((Bound<T::Value>, Bound<T::Value>), &str)> {
        let mut chars = text.char_indices().peekable();
        let open = chars.next()?.1;
        // A bound's text, and the character that ends it.
        let mut bound = || -> Option<(Option<String>, char, usize)> {
            let (mut held, mut some, mut quoted) = (String::new(), false, false);
            loop {
                let (at, c) = chars.next()?;
                match c {
                    '"' if quoted && chars.peek().is_some_and(|(_, next)| *next == '"') => held.push(chars.next()?.1),
                    '"' => quoted = !quoted,
                    '\\' => held.push(chars.next()?.1),
                    ',' | ')' | ']' if !quoted => return Some((some.then_some(held), c, at + 1)),
                    _ => held.push(c),
                }
                some = true;
            }
        };
        let ((start, ',', _), (end, close, after)) = (bound()?, bound()?) else { return None };
        let side = |text: Option<String>, included: bool| -> Option<Bound<T::Value>> {
            Some(match text {
                None => Bound::Unbounded,
                Some(text) if included => Bound::Included(T::read(&text)?),
                Some(text) => Bound::Excluded(T::read(&text)?),
            })
        };
        if !matches!(open, '[' | '(') || close == ',' {
            return None;
        }
        Some(((side(start, open == '[')?, side(end, close == ']')?), &text[after..]))
    }

    /// A driver's own type of a range.
    pub trait Ranged<T> {
        fn of(bounds: (Bound<T>, Bound<T>)) -> Self;
    }

    /// A range of the values `T` reads, as the driver's own type `R`.
    pub struct Range<R, T>(PhantomData<(R, T)>);

    impl<R: Ranged<T::Value>, T: Text<Postgres>> Text<Postgres> for Range<R, T> {
        type Value = R;
        fn read(text: &str) -> Option<R> {
            bounds::<T>(text).filter(|(_, rest)| rest.is_empty()).map(|(bounds, _)| R::of(bounds))
        }
    }

    /// A multirange, `{[1,3),[5,8)}`.
    pub struct Multirange<R, T>(PhantomData<(R, T)>);

    impl<R: Ranged<T::Value>, T: Text<Postgres>> Text<Postgres> for Multirange<R, T> {
        type Value = Vec<R>;
        fn read(text: &str) -> Option<Vec<R>> {
            let (mut rest, mut ranges) = (text.strip_prefix('{')?.strip_suffix('}')?, Vec::new());
            while !rest.is_empty() {
                let (range, after) = bounds::<T>(rest)?;
                ranges.push(R::of(range));
                rest = match after.strip_prefix(',') {
                    Some("") => return None,
                    Some(more) => more,
                    None if after.is_empty() => after,
                    None => return None,
                };
            }
            Some(ranges)
        }
    }

    /// The numbers a geometric value's text holds between its brackets, as `[(1,2),(3,4)]`.
    fn numbers(text: &str) -> Option<Vec<f64>> {
        let between = |c: char| "()[]{}<>, ".contains(c);
        text.split(between).filter(|number| !number.is_empty()).map(<f64 as Text<Postgres>>::read).collect()
    }

    fn all<const N: usize>(text: &str) -> Option<[f64; N]> {
        numbers(text)?.try_into().ok()
    }

    /// The points of a path's or a polygon's text, each made by `point`.
    fn points<P>(text: &str, point: impl Fn(f64, f64) -> P) -> Option<Vec<P>> {
        let numbers = numbers(text).filter(|numbers| numbers.len() % 2 == 0)?;
        Some(numbers.chunks(2).map(|pair| point(pair[0], pair[1])).collect())
    }

    /// Reads the types of `$types`, which has the fields of [`crate::pg_types`]'s.
    macro_rules! pg_values {
        ($driver:ident, $($types:tt)*) => {
            mod $driver {
                use super::{all, cents, interval, numbers, points, Postgres, Ranged, Text};
                use std::ops::Bound;
                use $($types)*::{PgBox, PgCircle, PgCube, PgInterval, PgLSeg, PgLine, PgMoney, PgPath, PgPoint, PgPolygon, PgRange};
                #[cfg(any(feature = "chrono", feature = "_time"))]
                use $($types)*::PgTimeTz;

                impl<T> Ranged<T> for PgRange<T> {
                    fn of((start, end): (Bound<T>, Bound<T>)) -> Self {
                        PgRange { start, end }
                    }
                }

                impl Text<Postgres> for PgMoney {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        cents(text).map(PgMoney)
                    }
                }

                impl Text<Postgres> for PgInterval {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        interval(text).map(|(months, days, microseconds)| PgInterval { months, days, microseconds })
                    }
                }

                impl Text<Postgres> for PgPoint {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        all(text).map(|[x, y]| PgPoint { x, y })
                    }
                }

                impl Text<Postgres> for PgLine {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        all(text).map(|[a, b, c]| PgLine { a, b, c })
                    }
                }

                impl Text<Postgres> for PgLSeg {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        all(text).map(|[start_x, start_y, end_x, end_y]| PgLSeg { start_x, start_y, end_x, end_y })
                    }
                }

                impl Text<Postgres> for PgBox {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        all(text).map(|[upper_right_x, upper_right_y, lower_left_x, lower_left_y]| PgBox { upper_right_x, upper_right_y, lower_left_x, lower_left_y })
                    }
                }

                impl Text<Postgres> for PgCircle {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        all(text).map(|[x, y, radius]| PgCircle { x, y, radius })
                    }
                }

                impl Text<Postgres> for PgPath {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        points(text, |x, y| PgPoint { x, y }).map(|points| PgPath { closed: text.starts_with('('), points })
                    }
                }

                impl Text<Postgres> for PgPolygon {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        points(text, |x, y| PgPoint { x, y }).map(|points| PgPolygon { points })
                    }
                }

                /// One corner, `(1, 2)`, for a cube that is a point, and else two.
                impl Text<Postgres> for PgCube {
                    type Value = Self;
                    fn read(text: &str) -> Option<Self> {
                        let corners = text.split("),(").map(numbers).collect::<Option<Vec<_>>>()?;
                        Some(match corners.as_slice() {
                            [point] => match point.as_slice() {
                                [x] => PgCube::Point(*x),
                                _ => PgCube::ZeroVolume(point.clone()),
                            },
                            [a, b] if a.len() == b.len() => match (a.as_slice(), b.as_slice()) {
                                ([a], [b]) => PgCube::OneDimensionInterval(*a, *b),
                                _ => PgCube::MultiDimension(corners),
                            },
                            _ => return None,
                        })
                    }
                }

                #[cfg(feature = "chrono")]
                moments!(Postgres, |parts| parts, PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset>);
                #[cfg(feature = "_time")]
                moments!(Postgres, |parts| parts, PgTimeTz<::time::Time, ::time::UtcOffset>);
            }
        };
    }
    #[cfg(feature = "_sqlx")]
    pg_values!(of_sqlx, crate::sqlx::postgres::types);
    pg_values!(of_reylo, crate::pg_types);

    // An instant's text always has its offset.
    #[cfg(feature = "chrono")]
    moments!(Postgres, |parts| parts, ::chrono::NaiveDate, ::chrono::NaiveTime, ::chrono::NaiveDateTime, ::chrono::DateTime<::chrono::Utc>);
    #[cfg(feature = "_time")]
    moments!(Postgres, |parts| parts, ::time::Date, ::time::Time, ::time::PrimitiveDateTime, ::time::OffsetDateTime);

    #[cfg(test)]
    mod tests {
        use super::{bounds, cents, interval, Text};
        use crate::pg_types::{PgCircle, PgCube, PgPath, PgPoint};
        use std::ops::Bound::{Excluded, Included, Unbounded};

        #[test]
        fn a_range_s_text_is_its_bounds() {
            let read = |text: &'static str| bounds::<String>(text).map(|((start, end), rest)| (start, end, rest));
            assert_eq!(read("[a,b)"), Some((Included("a".into()), Excluded("b".into()), "")));
            assert_eq!(read(r#"("a, ""b"")",c\]d],[x,y]"#), Some((Excluded(r#"a, "b")"#.into()), Included("c]d".into()), ",[x,y]")));
            // No text and empty text are two bounds.
            assert_eq!(read(r#"["",)"#), Some((Included(String::new()), Unbounded, "")));
            assert_eq!(read("(,)"), Some((Unbounded, Unbounded, "")));
            for text in ["empty", "", "[a,b", "[a)", "[a,b,c)", "a,b)"] {
                assert_eq!(read(text), None, "{text}");
            }
        }

        #[test]
        fn an_interval_is_its_months_days_and_microseconds_in_either_style() {
            let read = interval;
            assert_eq!(read("1 year 2 mons 3 days 04:05:06.789"), Some((14, 3, 14_706_789_000)));
            assert_eq!(read("P1Y2M3DT4H5M6.789S"), read("1 year 2 mons 3 days 04:05:06.789"));
            assert_eq!(read("-1 days +01:00:00"), Some((0, -1, 3_600_000_000)));
            assert_eq!(read("P-1DT1H"), read("-1 days +01:00:00"));
            assert_eq!(read("-00:00:00.000001"), Some((0, 0, -1)));
            assert_eq!(read("PT-0.000001S"), Some((0, 0, -1)));
            assert_eq!((read("00:00:00"), read("PT0S")), (Some((0, 0, 0)), Some((0, 0, 0))));
            assert_eq!(read("-2562047788:00:54.775808"), Some((0, 0, i64::MIN)));
            assert_eq!(read("infinity"), Some((i32::MAX, i32::MAX, i64::MAX)));
            // `sql_standard` and `postgres_verbose`, and none at all.
            for text in ["+1-2 -3 +4:05:06", "@ 1 year 2 mons", "", "P", "1 fortnight", "1 day 1"] {
                assert!(read(text).is_none() || text == "P", "{text}: {:?}", read(text));
            }
        }

        #[test]
        fn money_is_the_c_locale_s() {
            let read = cents;
            assert_eq!((read("$1.50"), read("-$1,234.50"), read("-$92,233,720,368,547,758.08")), (Some(150), Some(-123_450), Some(i64::MIN)));
            assert_eq!((read("1.234,50 €"), read("$1,234"), read("$1.234"), read("$92,233,720,368,547,758.08")), (None, None, None, None));
        }

        #[test]
        fn a_shape_is_its_numbers() {
            let (point, circle) = (<PgPoint as Text<super::Postgres>>::read, <PgCircle as Text<super::Postgres>>::read);
            assert_eq!((point("(1.5,-2)"), point("(1,2,3)"), point("(1,x)")), (Some(PgPoint { x: 1.5, y: -2.0 }), None, None));
            assert_eq!(circle("<(1,2),Infinity>"), Some(PgCircle { x: 1.0, y: 2.0, radius: f64::INFINITY }));
            let path = |text: &str| <PgPath as Text<super::Postgres>>::read(text).map(|path| (path.closed, path.points.len()));
            assert_eq!((path("[(0,0),(1,1)]"), path("((0,0),(1,1),(2,0))"), path("((0,0),1)")), (Some((false, 2)), Some((true, 3)), None));
            let cube = <PgCube as Text<super::Postgres>>::read;
            assert_eq!((cube("(1)"), cube("(1, 2)")), (Some(PgCube::Point(1.0)), Some(PgCube::ZeroVolume(vec![1.0, 2.0]))));
            assert_eq!((cube("(1),(2)"), cube("(1, 2),(3, 4)")), (Some(PgCube::OneDimensionInterval(1.0, 2.0)), Some(PgCube::MultiDimension(vec![vec![1.0, 2.0], vec![3.0, 4.0]]))));
        }

        #[test]
        fn bytes_are_read_in_either_form() {
            let read = |text: &str| <Vec<u8> as Text<super::Postgres>>::read(text);
            assert_eq!(read("\\x00ffAB"), Some(vec![0, 255, 171]));
            assert_eq!(read(r"a\\b\000\377"), Some(vec![b'a', b'\\', b'b', 0, 255]));
            assert_eq!((read(""), read("\\x0"), read("\\xzz"), read(r"\8")), (Some(vec![]), None, None, None));
        }
    }
}
#[cfg(feature = "postgres")]
pub use postgres::{Hstore, Multirange, Range, Vector};
#[cfg(all(feature = "postgres", feature = "pgvector"))]
pub use postgres::HalfVector;

#[cfg(feature = "mysql")]
mod mysql {
    use super::{base64_bytes, Document, MySql, Read, Text};
    use crate::sqlx::mysql::types::{MySqlTime, MySqlTimeSign};
    use crate::sqlx::mysql::{MySql as OnSqlx, MySqlTypeInfo, MySqlValueRef};
    use crate::sqlx::{Decode, Type, TypeInfo};
    use crate::BoxError as BoxDynError;

    impl<R: Read<MySql>> Type<OnSqlx> for Document<MySql, R> {
        fn type_info() -> MySqlTypeInfo {
            <str as Type<OnSqlx>>::type_info()
        }

        fn compatible(ty: &MySqlTypeInfo) -> bool {
            ty.name() == "JSON" || <Vec<u8> as Type<OnSqlx>>::compatible(ty)
        }
    }

    impl<'r, R: Read<MySql>> Decode<'r, OnSqlx> for Document<MySql, R> {
        fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
            Self::parse(std::str::from_utf8(<&[u8] as Decode<'r, OnSqlx>>::decode(value)?)?)
        }
    }

    /// The bytes MySQL writes with their protocol type and in base64, `base64:type15:AQI=`, broken in
    /// lines of 76; text that has no such prefix is what `coalesce` took in place of bytes.
    impl Text<MySql> for Vec<u8> {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            match text.strip_prefix("base64:type").and_then(|rest| rest.split_once(':')) {
                Some((ty, base64)) if ty.bytes().all(|b| b.is_ascii_digit()) => base64_bytes(base64),
                _ => Some(text.as_bytes().to_vec()),
            }
        }
    }

    /// A BIT's bits, which come as bytes, the first the highest.
    fn bits(text: &str) -> Option<u64> {
        let bytes = base64_bytes(text.strip_prefix("base64:type16:")?)?;
        (bytes.len() <= 8).then(|| bytes.iter().fold(0, |bits, byte| bits << 8 | u64::from(*byte)))
    }

    /// A number, or a BIT of more bits than one.
    impl Text<MySql> for u64 {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            text.parse().ok().or_else(|| bits(text))
        }
    }

    /// A truth value as `true` or as `1`, by the function that gives it, and a BIT(1).
    impl Text<MySql> for bool {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            match text {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => bits(text).filter(|bits| *bits < 2).map(|bits| bits == 1),
            }
        }
    }

    #[cfg(feature = "rust_decimal")]
    impl Text<MySql> for ::rust_decimal::Decimal {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            crate::exact::mysql::decimal(text).ok()
        }
    }

    /// A TIME, which runs past a day, `-30:59:59.000000`.
    impl Text<MySql> for MySqlTime {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            let (sign, text) = text.strip_prefix('-').map_or((MySqlTimeSign::Positive, text), |text| (MySqlTimeSign::Negative, text));
            let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
            let mut fields = whole.splitn(3, ':');
            let (hours, minutes, seconds) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
            MySqlTime::new(sign, hours, minutes, seconds, crate::moment::number(&format!("{fraction:0<6}"), 6)?).ok()
        }
    }

    // A TIMESTAMP is in the session's zone, which sqlx sets to UTC and its text leaves out.
    #[cfg(feature = "chrono")]
    moments!(MySql, |parts| parts, ::chrono::NaiveDate, ::chrono::NaiveDateTime);
    #[cfg(feature = "chrono")]
    moments!(MySql, |parts| crate::moment::Parts { east: Some(0), ..parts }, ::chrono::DateTime<::chrono::Utc>);
    #[cfg(feature = "_time")]
    moments!(MySql, |parts| parts, ::time::Date, ::time::PrimitiveDateTime);
    #[cfg(feature = "_time")]
    moments!(MySql, |parts| crate::moment::Parts { east: Some(0), ..parts }, ::time::OffsetDateTime);

    #[cfg(test)]
    mod tests {
        use super::{MySql, MySqlTime, Text};

        #[test]
        fn bytes_and_bits_are_read_from_base64() {
            let bytes = |text: &str| <Vec<u8> as Text<MySql>>::read(text);
            assert_eq!(bytes("base64:type252:AP8Q\nAP8="), Some(vec![0, 255, 16, 0, 255]));
            assert_eq!((bytes("base64:type15:"), bytes("base64:type15:AQ=="), bytes("base64:type15:%")), (Some(vec![]), Some(vec![1]), None));
            assert_eq!(bytes("base64:"), Some(b"base64:".to_vec()));
            assert_eq!(<u64 as Text<MySql>>::read("base64:type16:Cqo="), Some(0b1010_1010_1010));
            let truth = ["true", "0", "base64:type16:AQ==", "base64:type16:AA==", "5"].map(<bool as Text<MySql>>::read);
            assert_eq!(truth, [Some(true), Some(false), Some(true), Some(false), None]);
        }

        #[test]
        fn a_time_keeps_its_sign_and_its_fraction() {
            let read = |text: &str| <MySqlTime as Text<MySql>>::read(text).map(|t| t.to_string());
            assert_eq!(read("-30:59:59.250000").as_deref(), Some("-30:59:59.25"));
            assert_eq!(read("838:59:59").as_deref(), Some("838:59:59"));
            assert_eq!(read("10:00"), None);
        }
    }
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::{Document, Read, Sqlite, Text};
    use crate::sqlx::sqlite::{Sqlite as OnSqlx, SqliteTypeInfo, SqliteValueRef};
    use crate::sqlx::{Decode, Type};
    use crate::BoxError as BoxDynError;

    impl<R: Read<Sqlite>> Type<OnSqlx> for Document<Sqlite, R> {
        fn type_info() -> SqliteTypeInfo {
            <str as Type<OnSqlx>>::type_info()
        }

        fn compatible(ty: &SqliteTypeInfo) -> bool {
            <str as Type<OnSqlx>>::compatible(ty)
        }
    }

    impl<'r, R: Read<Sqlite>> Decode<'r, OnSqlx> for Document<Sqlite, R> {
        fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
            Self::parse(<&str as Decode<'r, OnSqlx>>::decode(value)?)
        }
    }

    /// A truth value is SQLite's `1` or `0`.
    impl Text<Sqlite> for bool {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            match text {
                "1" | "1.0" => Some(true),
                "0" | "0.0" => Some(false),
                _ => None,
            }
        }
    }
}

/// What `for json` writes.
#[cfg(feature = "tiberius_0_13")]
mod sqlserver {
    use super::{base64_bytes, SqlServer, Text};

    impl Text<SqlServer> for bool {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            text.parse().ok()
        }
    }

    impl Text<SqlServer> for Vec<u8> {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            base64_bytes(text)
        }
    }

    #[cfg(feature = "rust_decimal")]
    impl Text<SqlServer> for ::rust_decimal::Decimal {
        type Value = Self;
        fn read(text: &str) -> Option<Self> {
            Self::from_str_exact(text).ok()
        }
    }

    /// A `datetimeoffset`, whose offset of zero is written `Z`.
    #[cfg(feature = "tiberius_0_13")]
    impl<T> Text<SqlServer> for crate::tds::Zoned<T>
    where
        crate::tds::Zoned<T>: crate::moment::Moment,
    {
        type Value = T;
        fn read(text: &str) -> Option<T> {
            let parts = match text.strip_suffix('Z') {
                Some(local) => crate::moment::Parts { east: Some(0), ..crate::moment::iso(local)? },
                None => crate::moment::iso(text)?,
            };
            <Self as crate::moment::Moment>::of(parts).map(|zoned| zoned.0)
        }
    }

    #[cfg(feature = "chrono")]
    moments!(SqlServer, |parts| parts, ::chrono::NaiveDate, ::chrono::NaiveTime, ::chrono::NaiveDateTime);
    #[cfg(feature = "_time")]
    moments!(SqlServer, |parts| parts, ::time::Date, ::time::Time, ::time::PrimitiveDateTime);

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_value_is_read_from_what_for_json_writes() {
            assert_eq!((<Vec<u8> as Text<SqlServer>>::read("AQI="), <Vec<u8> as Text<SqlServer>>::read("")), (Some(vec![1, 2]), Some(vec![])));
            assert_eq!((<bool as Text<SqlServer>>::read("true"), <bool as Text<SqlServer>>::read("1")), (Some(true), None));
            assert_eq!(<f64 as Text<SqlServer>>::read("1.500000000000000e+000"), Some(1.5));
        }

        #[cfg(all(feature = "jiff", feature = "tiberius_0_13"))]
        #[test]
        fn an_offset_of_zero_is_utc() {
            let read = |text: &str| <crate::tds::Zoned<::jiff::ZonedDateTime> as Text<SqlServer>>::read(text).map(|at| at.to_string());
            assert_eq!(read("2026-10-20T10:00:00.1234567-07:00").as_deref(), Some("2026-10-20T10:00:00.1234567-07:00[-07:00]"));
            assert_eq!(read("2026-10-20T10:00:00Z").as_deref(), Some("2026-10-20T10:00:00+00:00[UTC]"));
        }
    }
}

#[cfg(all(test, feature = "postgres"))]
mod tests {
    use super::{Any, Built, Document, Fields, Keyed, List, Maybe, Object, Postgres, Read, Scalar, Typed};
    use serde::de::MapAccess;
    use serde_json::json;

    fn read<R: Read<Postgres>>(json: &str) -> Result<R::Value, String> {
        Document::<Postgres, R>::parse(json).map(|read| read.0).map_err(|e| e.to_string())
    }

    #[derive(Debug, PartialEq)]
    struct Post {
        id: i64,
        tags: Vec<Option<String>>,
        note: Option<String>,
    }

    /// As a module writes one, whose `note` may be missing.
    impl Object<Postgres> for Post {
        fn read<'de, A: MapAccess<'de>>(mut json: Fields<'_, 'de, A>) -> Result<Self, A::Error> {
            let (mut id, mut tags, mut note) = (None, None, None);
            while let Some(key) = json.key()? {
                match key.as_ref() {
                    "id" => id = Some(json.value::<Postgres, Scalar<i64>>("id")?),
                    "tags" => tags = Some(json.value::<Postgres, List<Maybe<Scalar<String>>>>("tags")?),
                    "note" => note = json.value::<Postgres, Maybe<Scalar<String>>>("note")?,
                    _ => json.skip()?,
                }
            }
            Ok(Post { id: json.held(id, "id")?, tags: json.held(tags, "tags")?, note })
        }
    }

    #[test]
    fn a_document_is_read_by_the_readers_of_its_values() {
        type Feed = List<Built<Post>>;
        let posts = read::<Feed>(r#"[{"id": 9007199254740993, "\u0074ags": ["a\"b", null], "added": {"since": [1]}}, {"id": 1, "id": 2, "tags": [], "note": "é"}]"#).unwrap();
        assert_eq!(posts, [Post { id: 9_007_199_254_740_993, tags: vec![Some("a\"b".into()), None], note: None }, Post { id: 2, tags: vec![], note: Some("é".into()) }]);
        assert_eq!(read::<(Scalar<i32>, Maybe<Scalar<f64>>)>(r#"[1, "NaN"]"#).map(|(a, b)| (a, b.unwrap().is_nan())), Ok((1, true)));
        assert_eq!(read::<Keyed<Any>>(r#"{"a": null, "b": 0.1}"#).unwrap(), [("a".to_string(), json!(null)), ("b".to_string(), json!(0.1))].into());
        assert_eq!(read::<Maybe<Typed<Vec<u8>>>>("null"), Ok(None));
        assert_eq!((read::<Scalar<()>>("\"\""), read::<Scalar<()>>("\"a\"").is_err()), (Ok(()), true));
    }

    #[test]
    fn an_error_says_where_the_value_stands() {
        type Feed = Keyed<List<Built<Post>>>;
        let failed = |json: &str| read::<Feed>(json).unwrap_err();
        assert_eq!(failed(r#"{"new": [{"id": 1, "tags": []}, {"id": 1.5, "tags": []}]}"#), "the JSON at new[1].id holds \"1.5\", which i64 can't: write it as text (`x::text`) to keep it");
        assert_eq!(failed(r#"{"new": [{"id": null, "tags": []}]}"#), "the JSON at new[0].id is null, where i64 is read");
        assert_eq!(failed(r#"{"new": [{"id": 1}]}"#), "the JSON at new[0] has no key \"tags\"");
        assert_eq!(failed(r#"{"new": {}}"#), "invalid type: map, expected a list at new");
        assert_eq!(read::<(Scalar<i32>, Scalar<i32>)>("[1]").unwrap_err(), "invalid length 1, expected a list of 2");
        assert_eq!(read::<(Scalar<i32>,)>("[1, 2]").unwrap_err(), "invalid length 2, expected a list of 1");
        assert_eq!(read::<Typed<bool>>("1").unwrap_err(), "the JSON: invalid type: integer `1`, expected a boolean");
        assert_eq!(read::<Keyed<Any>>(r#"{"n": 1e400}"#).unwrap_err(), "the JSON at n: number out of range");
        assert_eq!(super::type_name::<Vec<Option<std::ops::Range<String>>>>(), "Vec<Option<Range<String>>>");
    }

    #[test]
    fn a_number_keeps_its_digits_or_is_refused() {
        assert_eq!(read::<Scalar<f32>>("1.100000023841858"), Ok(1.1));
        assert!(read::<Scalar<f32>>("1e300").is_err());
        assert_eq!(read::<Scalar<f32>>("\"-Infinity\""), Ok(f32::NEG_INFINITY));
        let number = |text: &str| read::<Scalar<serde_json::Number>>(text).map(|n| n.to_string());
        assert_eq!((number("9007199254740993"), number("18446744073709551615"), number("1.5")), (Ok("9007199254740993".into()), Ok("18446744073709551615".into()), Ok("1.5".into())));
        // Past an integer's 64 bits only a float is written, as jsonb writes 1e20, and -0 is one.
        assert_eq!((number("100000000000000000000"), number("-0")), (Ok("1e+20".into()), Ok("-0.0".into())));
        // 1.7976931348623157e308 in 15 digits is past every f64, and SQLite's own infinity is one.
        assert!(read::<Scalar<f64>>("1.79769313486232e+308").is_err() && number("1.79769313486232e+308").is_err());
        assert_eq!((read::<Scalar<f64>>("-9.0e+999"), read::<Scalar<f64>>("\"nan\"").is_err()), (Ok(f64::NEG_INFINITY), true));
    }
}
