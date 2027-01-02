//! Postgres's binary form of each value, read ([`PgBinary`]) and written ([`PgWrite`]) here for whichever
//! driver carries it. sqlx reads and writes the plain ones itself, and gives reylo the rest: ranges,
//! multiranges, and composite records (including domains, custom types, and anonymous `ROW(…)` values), on
//! sqlx 0.8 and 0.9 ([`on_sqlx`]). tokio-postgres hands reylo each value's bytes.

use crate::row_order::PgFields;
use crate::BoxError as BoxDynError;
use std::ops::Bound;

#[cfg(feature = "_sqlx")]
mod on_sqlx {
    use super::*;
    use crate::sqlx::encode::IsNull;
    use crate::sqlx::postgres::types::{Oid, PgHstore, PgLQuery, PgLTree, PgRange};
    use crate::sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, PgTypeKind, PgValueFormat, PgValueRef, Postgres};
    use crate::sqlx::{Decode, Encode, Type, TypeInfo};
    use std::str::FromStr;

    /// Unwraps any number of nested Postgres domains to the underlying base `PgTypeInfo`.
    #[doc(hidden)]
    pub fn unwrap_domain(mut ty: &PgTypeInfo) -> &PgTypeInfo {
        while let PgTypeKind::Domain(base) = ty.kind() {
            ty = base;
        }
        ty
    }

    /// Whether `ty` is the type an analysis names `name`, its schema first. Postgres prints a type's name in quotes
    /// where SQL needs them, as a table's named `user`, and with its schema where the search path lacks it.
    #[doc(hidden)]
    pub fn is_named(ty: &PgTypeInfo, name: &str) -> bool {
        same_name(ty.name(), name)
    }

    pub(super) fn same_name(found: &str, name: &str) -> bool {
        // Most names need neither, and a row is asked for each of its columns.
        if name.strip_suffix(found).is_some_and(|schema| schema.is_empty() || schema.ends_with('.')) {
            return true;
        }
        let ((here, found), (schema, name)) = (identifiers(found), identifiers(name));
        found == name && (here.is_none() || schema.is_none() || here == schema)
    }

    /// A name's schema, where it has one, and the name itself, each without its quotes.
    fn identifiers(name: &str) -> (Option<String>, String) {
        let unquoted = |part: &str| part.strip_prefix('"').and_then(|part| part.strip_suffix('"')).map_or_else(|| part.to_owned(), |part| part.replace("\"\"", "\""));
        let mut quoted = false;
        let dots = name.char_indices().filter(|(_, c)| {
            quoted ^= *c == '"';
            *c == '.' && !quoted
        });
        match dots.map(|(at, _)| at).last() {
            Some(at) => (Some(unquoted(&name[..at])), unquoted(&name[at + 1..])),
            None => (None, unquoted(name)),
        }
    }

    /// Wrapper for sqlx Postgres extension types (`PgCube`, `PgLTree`, `PgLQuery`) whose default
    /// `Type::compatible` does not unwrap domains (such as `earthdistance`'s `earth` domain over
    /// `cube`).
    #[doc(hidden)]
    #[derive(Debug, Clone, PartialEq)]
    pub struct PgDomainWrap<T>(pub T);

    impl<T: Type<Postgres>> Type<Postgres> for PgDomainWrap<T> {
        fn type_info() -> PgTypeInfo {
            T::type_info()
        }

        fn compatible(ty: &PgTypeInfo) -> bool {
            T::compatible(unwrap_domain(ty))
        }
    }

    impl<T: Type<Postgres> + PgHasArrayType> PgHasArrayType for PgDomainWrap<T> {
        fn array_type_info() -> PgTypeInfo {
            T::array_type_info()
        }

        fn array_compatible(ty: &PgTypeInfo) -> bool {
            let ty = unwrap_domain(ty);
            T::array_compatible(ty) || matches!(ty.kind(), PgTypeKind::Array(el) if Self::compatible(el))
        }
    }

    impl<T: PgBinary> PgBinary for PgDomainWrap<T> {
        fn decode_pg_binary(bytes: &[u8], oid: u32) -> Result<Self, BoxDynError> {
            Ok(PgDomainWrap(T::decode_pg_binary(bytes, oid)?))
        }
    }

    impl<'r, T: Decode<'r, Postgres>> Decode<'r, Postgres> for PgDomainWrap<T> {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            Ok(PgDomainWrap(T::decode(value)?))
        }
    }

    impl<'q, T: Encode<'q, Postgres>> Encode<'q, Postgres> for PgDomainWrap<T> {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            self.0.encode_by_ref(buf)
        }

        fn size_hint(&self) -> usize {
            self.0.size_hint()
        }
    }

    impl PgBinary for Oid {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Ok(Oid(u32::from_be_bytes(bytes.try_into()?)))
        }
    }

    impl PgBinary for PgHstore {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Ok(PgHstore(read_hstore(bytes)?))
        }
    }

    impl PgBinary for PgLTree {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            let (&ver, rest) = bytes.split_first().ok_or("empty binary ltree")?;
            if ver != 1 {
                return Err(format!("unsupported ltree binary version {ver}").into());
            }
            Ok(PgLTree::from_str(std::str::from_utf8(rest)?)?)
        }
    }

    impl PgBinary for PgLQuery {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            let (&ver, rest) = bytes.split_first().ok_or("empty binary lquery")?;
            if ver != 1 {
                return Err(format!("unsupported lquery binary version {ver}").into());
            }
            Ok(PgLQuery::from_str(std::str::from_utf8(rest)?)?)
        }
    }

    /// Encodes a single `T` with its 4-byte big-endian length prefix (`-1` if `IsNull::Yes`).
    #[doc(hidden)]
    pub fn encode_pg_len_prefixed<'q, T: Encode<'q, Postgres>>(value: &T, buf: &mut PgArgumentBuffer) -> Result<(), BoxDynError> {
        let start = buf.len();
        buf.extend_from_slice(&0i32.to_be_bytes());
        match value.encode_by_ref(buf)? {
            IsNull::Yes => {
                buf.truncate(start + 4);
                buf[start..start + 4].copy_from_slice(&(-1i32).to_be_bytes());
            }
            IsNull::No => {
                let len = i32::try_from(buf.len() - (start + 4)).map_err(|_| "encoded value exceeds Postgres 2 GiB limit")?;
                buf[start..start + 4].copy_from_slice(&len.to_be_bytes());
            }
        }
        Ok(())
    }

    /// Encodes `PgRange<T>` into Postgres's binary range format (works for both built-in and custom
    /// range types, and supports subtype codec wrappers).
    #[doc(hidden)]
    pub fn encode_pg_range<'q, T: Encode<'q, Postgres>>(range: &PgRange<T>, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.push(range_flags(&range.start, &range.end));
        if let Bound::Included(v) | Bound::Excluded(v) = &range.start {
            encode_pg_len_prefixed(v, buf)?;
        }
        if let Bound::Included(v) | Bound::Excluded(v) = &range.end {
            encode_pg_len_prefixed(v, buf)?;
        }
        Ok(IsNull::No)
    }

    /// Built-in Postgres range wrapper (`int4range`, `int8range`, `numrange`, `daterange`, `tsrange`,
    /// `tstzrange`): unwraps domains on compatibility checks, decodes bounds through `PgBinary`
    /// (rejecting infinities/out-of-range dates & decimals), and refuses empty ranges.
    #[doc(hidden)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PgRangeCodec<T>(pub PgRange<T>);

    impl<T> Type<Postgres> for PgRangeCodec<T>
    where
        PgRange<T>: Type<Postgres>,
    {
        fn type_info() -> PgTypeInfo {
            <PgRange<T> as Type<Postgres>>::type_info()
        }

        fn compatible(ty: &PgTypeInfo) -> bool {
            <PgRange<T> as Type<Postgres>>::compatible(unwrap_domain(ty))
        }
    }

    impl<T> PgHasArrayType for PgRangeCodec<T>
    where
        PgRange<T>: Type<Postgres> + PgHasArrayType,
    {
        fn array_type_info() -> PgTypeInfo {
            <PgRange<T> as PgHasArrayType>::array_type_info()
        }

        fn array_compatible(ty: &PgTypeInfo) -> bool {
            let ty = unwrap_domain(ty);
            <PgRange<T> as PgHasArrayType>::array_compatible(ty) || matches!(ty.kind(), PgTypeKind::Array(el) if Self::compatible(el))
        }
    }

    impl<T: PgBinary> PgBinary for PgRangeCodec<T> {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            PgRange::decode_pg_binary(bytes, 0).map(PgRangeCodec)
        }
    }

    impl<'r, T> Decode<'r, Postgres> for PgRangeCodec<T>
    where
        T: PgBinary + Type<Postgres> + for<'a> Decode<'a, Postgres>,
    {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            match value.format() {
                PgValueFormat::Binary => Self::decode_pg_binary(value.as_bytes()?, 0),
                PgValueFormat::Text => {
                    if value.as_str()?.trim().eq_ignore_ascii_case("empty") {
                        return Err("an empty range has no representation in PgRange: read the column as text (`x::text`) to keep it".into());
                    }
                    Ok(PgRangeCodec(<PgRange<T> as Decode<'r, Postgres>>::decode(value)?))
                }
            }
        }
    }

    impl<'q, T: Encode<'q, Postgres>> Encode<'q, Postgres> for PgRangeCodec<T> {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            encode_pg_range(&self.0, buf)
        }
    }
}
#[cfg(feature = "_sqlx")]
pub use on_sqlx::{encode_pg_len_prefixed, encode_pg_range, is_named, unwrap_domain, PgDomainWrap, PgRangeCodec};

/// Decodes a Postgres value directly from its binary wire payload: a column on tokio-postgres, and on
/// either driver what stands inside a composite record, a range, a multirange or an array.
#[doc(hidden)]
pub trait PgBinary: Sized {
    /// A row value's fields, or those of the one an array holds, which are read by name where the value's type
    /// is known (`crate::row_order`).
    const FIELDS: Option<&'static PgFields> = None;

    fn decode_pg_binary(bytes: &[u8], oid: u32) -> Result<Self, BoxDynError>;
}

/// Writes a value's binary form, which Postgres reads as the type the value is given for.
#[doc(hidden)]
pub trait PgWrite {
    /// Appends the value to `out`. `ty` is its type, whose element's id an array writes.
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError>;

    /// Whether it is NULL, which has no binary form.
    fn is_null(&self) -> bool {
        false
    }
}

/// A Postgres type by the ids a value of it is written with: its own, and its elements' for an array. Only
/// a built-in type's id is the same in every database. Any other is 0, which leaves the type to the server:
/// it infers a parameter's as the query's analysis did, and inside an array or a record holds a value to
/// its type's id only where both are built in.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgType {
    pub id: u32,
    pub element: u32,
}

impl PgType {
    pub const OTHER: PgType = PgType { id: 0, element: 0 };

    pub const fn of(id: u32) -> PgType {
        PgType { id, element: 0 }
    }

    pub const fn array(id: u32, element: u32) -> PgType {
        PgType { id, element }
    }
}

/// `value` after its length, -1 for NULL.
pub(crate) fn write_with_len<T: PgWrite + ?Sized>(value: &T, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
    let start = out.len();
    out.extend_from_slice(&(-1i32).to_be_bytes());
    if !value.is_null() {
        value.write_pg(ty, out)?;
        let len = i32::try_from(out.len() - start - 4).map_err(|_| "a value past Postgres's 2 GiB")?;
        out[start..start + 4].copy_from_slice(&len.to_be_bytes());
    }
    Ok(())
}

// --- Primitive & std PgBinary impls --------------------------------------------------------------

macro_rules! write_as_bytes {
    ($($ty:ty),*) => {
        $(impl PgWrite for $ty {
            fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                out.extend_from_slice(&self.to_be_bytes());
                Ok(())
            }
        })*
    };
}
write_as_bytes!(i8, i16, i32, i64, u32, u64, f32, f64);

impl PgWrite for bool {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.push(u8::from(*self));
        Ok(())
    }
}

impl PgWrite for str {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.extend_from_slice(self.as_bytes());
        Ok(())
    }
}

impl PgWrite for String {
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        self.as_str().write_pg(ty, out)
    }
}

impl PgWrite for Vec<u8> {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.extend_from_slice(self);
        Ok(())
    }
}

impl<T: PgWrite + ?Sized> PgWrite for &T {
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        T::write_pg(self, ty, out)
    }

    fn is_null(&self) -> bool {
        T::is_null(self)
    }
}

impl<T: PgWrite> PgWrite for Option<T> {
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        self.as_ref().map_or(Ok(()), |value| value.write_pg(ty, out))
    }

    fn is_null(&self) -> bool {
        self.as_ref().is_none_or(T::is_null)
    }
}

/// An array of one dimension, whose first element is at 1.
impl<T: PgWrite> PgWrite for Vec<T> {
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        let len = i32::try_from(self.len()).map_err(|_| "an array of more elements than Postgres holds")?;
        for part in [i32::from(len > 0), i32::from(self.iter().any(T::is_null))] {
            out.extend_from_slice(&part.to_be_bytes());
        }
        out.extend_from_slice(&ty.element.to_be_bytes());
        if len > 0 {
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(&1i32.to_be_bytes());
        }
        self.iter().try_for_each(|value| write_with_len(value, PgType::of(ty.element), out))
    }
}

impl PgBinary for bool {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let [b]: [u8; 1] = bytes.try_into().map_err(|_| format!("expected 1 byte for bool, got {}", bytes.len()))?;
        Ok(b != 0)
    }
}

impl PgBinary for i8 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let [b]: [u8; 1] = bytes.try_into().map_err(|_| format!("expected 1 byte for i8, got {}", bytes.len()))?;
        Ok(b as i8)
    }
}

impl PgBinary for i16 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(i16::from_be_bytes(bytes.try_into()?))
    }
}

impl PgBinary for i32 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(i32::from_be_bytes(bytes.try_into()?))
    }
}

impl PgBinary for i64 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(i64::from_be_bytes(bytes.try_into()?))
    }
}

impl PgBinary for u32 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(u32::from_be_bytes(bytes.try_into()?))
    }
}

impl PgBinary for u64 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(u64::from_be_bytes(bytes.try_into()?))
    }
}

impl PgBinary for f32 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(f32::from_be_bytes(bytes.try_into()?))
    }
}

impl PgBinary for f64 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(f64::from_be_bytes(bytes.try_into()?))
    }
}

impl PgBinary for String {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(std::str::from_utf8(bytes)?.to_owned())
    }
}

impl PgBinary for Vec<u8> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(bytes.to_vec())
    }
}

impl PgBinary for () {
    fn decode_pg_binary(_bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(())
    }
}

/// JSON/JSONB binary payload: `jsonb` prefixes UTF-8 JSON with version byte `0x01`, which can
/// never start a valid JSON value (`json` sends raw UTF-8 with no prefix). Checking for `0x01`
/// works for `json`, `jsonb`, and domains over either.
pub(crate) fn json_payload(bytes: &[u8]) -> &[u8] {
    if bytes.first() == Some(&1) { &bytes[1..] } else { bytes }
}

impl PgBinary for serde_json::Value {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(serde_json::from_slice(json_payload(bytes))?)
    }
}

/// Decodes a `json` or `jsonb` field inside a binary composite record into `T: DeserializeOwned`,
/// without naming `sqlx::types::Json` in `reylo` itself (so `sqlx_0_8` compiles without `sqlx/json`).
#[doc(hidden)]
pub struct PgBinaryJson<T>(pub T);

impl<T: serde::de::DeserializeOwned> PgBinary for PgBinaryJson<T> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgBinaryJson(serde_json::from_slice(json_payload(bytes))?))
    }
}

/// Any value serde writes, as `json`.
#[doc(hidden)]
pub struct PgJson<T>(pub T);

impl<T: serde::Serialize> PgWrite for PgJson<T> {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        Ok(serde_json::to_writer(out, &self.0)?)
    }
}

/// Any value serde writes, as `jsonb`, whose binary form is a version before the text.
#[doc(hidden)]
pub struct PgJsonb<T>(pub T);

impl<T: serde::Serialize> PgWrite for PgJsonb<T> {
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.push(1);
        PgJson(&self.0).write_pg(ty, out)
    }
}

/// Decodes any `reylo::Enum` (Postgres enum or CHECK-list enum) from its UTF-8 binary label.
#[doc(hidden)]
pub struct PgBinaryEnum<T>(pub T);

impl<T: crate::Enum> PgBinary for PgBinaryEnum<T> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let label = std::str::from_utf8(bytes)?;
        let v = T::from_label(label).ok_or_else(|| format!("{label:?} is no value of the enum ({})", T::LABELS.join(", ")))?;
        Ok(PgBinaryEnum(v))
    }
}

impl<T: crate::Enum> PgWrite for PgBinaryEnum<T> {
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        self.0.label().write_pg(ty, out)
    }
}

// --- The types sqlx has of its own, and reylo for tokio-postgres ---------------------------------

fn read_be_f64(bytes: &[u8], at: usize) -> Result<f64, BoxDynError> {
    Ok(f64::from_be_bytes(bytes.get(at..at + 8).ok_or("truncated float8")?.try_into()?))
}

/// The set bit of a cube's dimension count that says its two corners are one point, written once.
const CUBE_IS_POINT: usize = 0x8000_0000;

/// A path's or a polygon's points, after their count.
fn write_points<P: PgWrite>(points: &[P], ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
    out.extend_from_slice(&i32::try_from(points.len())?.to_be_bytes());
    points.iter().try_for_each(|point| point.write_pg(ty, out))
}

fn write_floats(values: &[f64], out: &mut Vec<u8>) -> Result<(), BoxDynError> {
    values.iter().for_each(|v| out.extend_from_slice(&v.to_be_bytes()));
    Ok(())
}

/// Reads and writes the types of `$types`, which has the fields of [`crate::pg_types`]'s.
macro_rules! pg_values {
    ($driver:ident, $($types:tt)*) => {
        mod $driver {
            use super::*;
            use $($types)*::{PgBox, PgCircle, PgCube, PgInterval, PgLSeg, PgLine, PgMoney, PgPath, PgPoint, PgPolygon, PgRange};
            #[cfg(any(feature = "chrono", feature = "_time"))]
            use $($types)*::PgTimeTz;

            impl PgBinary for PgInterval {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() != 16 {
                        return Err(format!("expected 16 bytes for interval, got {}", bytes.len()).into());
                    }
                    Ok(PgInterval {
                        microseconds: i64::from_be_bytes(bytes[0..8].try_into()?),
                        days: i32::from_be_bytes(bytes[8..12].try_into()?),
                        months: i32::from_be_bytes(bytes[12..16].try_into()?),
                    })
                }
            }

            impl PgBinary for PgMoney {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    Ok(PgMoney(i64::from_be_bytes(bytes.try_into()?)))
                }
            }

            impl PgBinary for PgPoint {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() != 16 {
                        return Err(format!("expected 16 bytes for point, got {}", bytes.len()).into());
                    }
                    Ok(PgPoint { x: read_be_f64(bytes, 0)?, y: read_be_f64(bytes, 8)? })
                }
            }

            impl PgBinary for PgLine {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() != 24 {
                        return Err(format!("expected 24 bytes for line, got {}", bytes.len()).into());
                    }
                    Ok(PgLine { a: read_be_f64(bytes, 0)?, b: read_be_f64(bytes, 8)?, c: read_be_f64(bytes, 16)? })
                }
            }

            impl PgBinary for PgLSeg {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() != 32 {
                        return Err(format!("expected 32 bytes for lseg, got {}", bytes.len()).into());
                    }
                    Ok(PgLSeg { start_x: read_be_f64(bytes, 0)?, start_y: read_be_f64(bytes, 8)?, end_x: read_be_f64(bytes, 16)?, end_y: read_be_f64(bytes, 24)? })
                }
            }

            impl PgBinary for PgBox {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() != 32 {
                        return Err(format!("expected 32 bytes for box, got {}", bytes.len()).into());
                    }
                    Ok(PgBox { upper_right_x: read_be_f64(bytes, 0)?, upper_right_y: read_be_f64(bytes, 8)?, lower_left_x: read_be_f64(bytes, 16)?, lower_left_y: read_be_f64(bytes, 24)? })
                }
            }

            impl PgBinary for PgPath {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() < 5 {
                        return Err("path binary shorter than header".into());
                    }
                    let closed = bytes[0] != 0;
                    let count = i32::from_be_bytes(bytes[1..5].try_into()?) as usize;
                    if bytes.len() != 5 + count * 16 {
                        return Err(format!("path binary length mismatch: expected {}, got {}", 5 + count * 16, bytes.len()).into());
                    }
                    let mut points = Vec::with_capacity(count);
                    for i in 0..count {
                        let at = 5 + i * 16;
                        points.push(PgPoint { x: read_be_f64(bytes, at)?, y: read_be_f64(bytes, at + 8)? });
                    }
                    Ok(PgPath { closed, points })
                }
            }

            impl PgBinary for PgPolygon {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() < 4 {
                        return Err("polygon binary shorter than header".into());
                    }
                    let count = i32::from_be_bytes(bytes[0..4].try_into()?) as usize;
                    if bytes.len() != 4 + count * 16 {
                        return Err(format!("polygon binary length mismatch: expected {}, got {}", 4 + count * 16, bytes.len()).into());
                    }
                    let mut points = Vec::with_capacity(count);
                    for i in 0..count {
                        let at = 4 + i * 16;
                        points.push(PgPoint { x: read_be_f64(bytes, at)?, y: read_be_f64(bytes, at + 8)? });
                    }
                    Ok(PgPolygon { points })
                }
            }

            impl PgBinary for PgCircle {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() != 24 {
                        return Err(format!("expected 24 bytes for circle, got {}", bytes.len()).into());
                    }
                    Ok(PgCircle { x: read_be_f64(bytes, 0)?, y: read_be_f64(bytes, 8)?, radius: read_be_f64(bytes, 16)? })
                }
            }

            impl PgBinary for PgCube {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    if bytes.len() < 4 {
                        return Err("cube binary shorter than header".into());
                    }
                    let packed = u32::from_be_bytes(bytes[0..4].try_into()?) as usize;
                    let is_point = packed & CUBE_IS_POINT != 0;
                    let dims = packed & !CUBE_IS_POINT;
                    let rest = &bytes[4..];
                    let expected = dims * 8 * if is_point { 1 } else { 2 };
                    if rest.len() != expected {
                        return Err(format!("cube binary length mismatch: expected {expected}, got {}", rest.len()).into());
                    }
                    let mut floats = rest.chunks_exact(8).map(|c| f64::from_be_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]));
                    match (is_point, dims) {
                        (true, 1) => Ok(PgCube::Point(floats.next().unwrap())),
                        (true, _) => Ok(PgCube::ZeroVolume(floats.collect())),
                        (false, 1) => Ok(PgCube::OneDimensionInterval(floats.next().unwrap(), floats.next().unwrap())),
                        (false, _) => {
                            let first: Vec<f64> = floats.by_ref().take(dims).collect();
                            let second: Vec<f64> = floats.collect();
                            Ok(PgCube::MultiDimension(vec![first, second]))
                        }
                    }
                }
            }

            impl PgWrite for PgInterval {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    out.extend_from_slice(&self.microseconds.to_be_bytes());
                    out.extend_from_slice(&self.days.to_be_bytes());
                    out.extend_from_slice(&self.months.to_be_bytes());
                    Ok(())
                }
            }

            impl PgWrite for PgMoney {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    out.extend_from_slice(&self.0.to_be_bytes());
                    Ok(())
                }
            }

            impl PgWrite for PgPoint {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    write_floats(&[self.x, self.y], out)
                }
            }

            impl PgWrite for PgLine {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    write_floats(&[self.a, self.b, self.c], out)
                }
            }

            impl PgWrite for PgLSeg {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    write_floats(&[self.start_x, self.start_y, self.end_x, self.end_y], out)
                }
            }

            impl PgWrite for PgBox {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    write_floats(&[self.upper_right_x, self.upper_right_y, self.lower_left_x, self.lower_left_y], out)
                }
            }

            impl PgWrite for PgCircle {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    write_floats(&[self.x, self.y, self.radius], out)
                }
            }

            impl PgWrite for PgPath {
                fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    out.push(u8::from(self.closed));
                    write_points(&self.points, ty, out)
                }
            }

            impl PgWrite for PgPolygon {
                fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    write_points(&self.points, ty, out)
                }
            }

            impl PgWrite for PgCube {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    let (dimensions, corners): (usize, &[&[f64]]) = match self {
                        PgCube::Point(x) => (1 | CUBE_IS_POINT, &[&[*x]]),
                        PgCube::ZeroVolume(point) => (point.len() | CUBE_IS_POINT, &[point]),
                        PgCube::OneDimensionInterval(a, b) => (1, &[&[*a], &[*b]]),
                        PgCube::MultiDimension(corners) => match corners.as_slice() {
                            [first, second] if first.len() == second.len() => (first.len(), &[first, second]),
                            _ => return Err("a cube has two corners, of as many dimensions each".into()),
                        },
                    };
                    out.extend_from_slice(&u32::try_from(dimensions)?.to_be_bytes());
                    corners.iter().try_for_each(|corner| write_floats(corner, out))
                }
            }

            impl<T: PgBinary> PgBinary for PgRange<T> {
                /// Refuses an empty range rather than give back one with no bounds.
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    let (start, end) = read_range(bytes)?;
                    Ok(PgRange { start, end })
                }
            }

            impl<T: PgWrite> PgWrite for PgRange<T> {
                fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    out.push(range_flags(&self.start, &self.end));
                    for bound in [&self.start, &self.end] {
                        if let Bound::Included(v) | Bound::Excluded(v) = bound {
                            write_with_len(v, PgType::OTHER, out)?;
                        }
                    }
                    Ok(())
                }
            }

            #[cfg(feature = "chrono")]
            impl PgBinary for PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset> {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    let (time, offset) = crate::exact::chrono::decode_timetz(bytes)?;
                    Ok(PgTimeTz { time, offset })
                }
            }

            #[cfg(feature = "chrono")]
            impl PgWrite for PgTimeTz<::chrono::NaiveTime, ::chrono::FixedOffset> {
                fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    self.time.write_pg(ty, out)?;
                    out.extend_from_slice(&self.offset.utc_minus_local().to_be_bytes());
                    Ok(())
                }
            }

            #[cfg(feature = "_time")]
            impl PgBinary for PgTimeTz<::time::Time, ::time::UtcOffset> {
                fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                    let (time, offset) = crate::exact::time::decode_timetz(bytes)?;
                    Ok(PgTimeTz { time, offset })
                }
            }

            #[cfg(feature = "_time")]
            impl PgWrite for PgTimeTz<::time::Time, ::time::UtcOffset> {
                fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                    self.time.write_pg(ty, out)?;
                    out.extend_from_slice(&(-self.offset.whole_seconds()).to_be_bytes());
                    Ok(())
                }
            }
        }
    };
}
#[cfg(feature = "_sqlx")]
pg_values!(of_sqlx, crate::sqlx::postgres::types);
pg_values!(of_reylo, crate::pg_types);

// --- Feature-gated PgBinary impls ----------------------------------------------------------------

#[cfg(feature = "uuid")]
impl PgBinary for ::uuid::Uuid {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(::uuid::Uuid::from_slice(bytes)?)
    }
}

#[cfg(feature = "uuid")]
impl PgWrite for ::uuid::Uuid {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.extend_from_slice(self.as_bytes());
        Ok(())
    }
}

/// The binary `numeric` of the decimal digits `digits`, the last `scale` of them after the point: the
/// count of its base-10000 digits, the weight of the first, its sign and its scale, then the digits.
#[cfg(any(feature = "rust_decimal", feature = "bigdecimal"))]
fn write_numeric(negative: bool, digits: &str, scale: i64, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
    let too_long = || "a decimal of more digits than a Postgres numeric holds";
    let digits = digits.trim_start_matches('0');
    // The digits before the point, less than none where zeros follow it, filled out to a multiple of 4.
    let whole = digits.len() as i128 - i128::from(scale);
    let lead = (-whole).rem_euclid(4);
    let padded: Vec<u8> = std::iter::repeat_n(0, lead as usize).chain(digits.bytes().map(|b| b - b'0')).collect();
    let mut groups: Vec<u16> = padded.chunks(4).map(|four| (0..4).fold(0, |n, i| n * 10 + u16::from(four.get(i).copied().unwrap_or(0)))).collect();
    let mut weight = (whole + lead) / 4 - 1;
    while groups.last() == Some(&0) {
        groups.pop();
    }
    if groups.is_empty() {
        weight = 0;
    }
    let sign: u16 = if negative && !groups.is_empty() { 0x4000 } else { 0 };
    out.extend_from_slice(&u16::try_from(groups.len()).map_err(|_| too_long())?.to_be_bytes());
    out.extend_from_slice(&i16::try_from(weight).map_err(|_| too_long())?.to_be_bytes());
    out.extend_from_slice(&sign.to_be_bytes());
    out.extend_from_slice(&u16::try_from(scale.max(0)).ok().filter(|scale| *scale < 0x4000).ok_or_else(too_long)?.to_be_bytes());
    groups.iter().for_each(|group| out.extend_from_slice(&group.to_be_bytes()));
    Ok(())
}

#[cfg(feature = "rust_decimal")]
impl PgWrite for ::rust_decimal::Decimal {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        write_numeric(self.is_sign_negative(), &self.mantissa().unsigned_abs().to_string(), self.scale().into(), out)
    }
}

#[cfg(feature = "bigdecimal")]
impl PgWrite for ::bigdecimal::BigDecimal {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        let (digits, scale) = self.as_bigint_and_exponent();
        write_numeric(digits.sign() == ::bigdecimal::num_bigint::Sign::Minus, &digits.magnitude().to_string(), scale, out)
    }
}

#[cfg(feature = "rust_decimal")]
impl PgBinary for ::rust_decimal::Decimal {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        crate::exact::decimal::binary(bytes)
    }
}

#[cfg(feature = "bigdecimal")]
impl PgBinary for ::bigdecimal::BigDecimal {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        use bigdecimal::num_bigint::{BigInt, Sign};
        let field = |at: usize| -> Result<u16, BoxDynError> {
            Ok(u16::from_be_bytes(bytes.get(at..at + 2).ok_or("a numeric shorter than its header")?.try_into()?))
        };
        let (count, weight, sign, dscale) = (usize::from(field(0)?), field(2)? as i16, field(4)?, i64::from(field(6)?));
        let sign = match sign {
            0x0000 => Sign::Plus,
            0x4000 => Sign::Minus,
            0xC000 => return Err("NaN is no Rust decimal: read the column as text (`x::text`) to keep it".into()),
            0xD000 => return Err("Infinity is no Rust decimal: read the column as text (`x::text`) to keep it".into()),
            _ => return Err("-Infinity is no Rust decimal: read the column as text (`x::text`) to keep it".into()),
        };
        let mut mag = BigInt::from(0u32);
        for i in 0..count {
            let digit = u32::from(field(8 + 2 * i)?);
            mag = mag * 10_000u32 + digit;
        }
        let mut int = if sign == Sign::Minus { -mag } else { mag };
        let exponent = 4 * (i64::from(weight) - count as i64 + 1);
        let mut scale = if exponent >= 0 {
            for _ in 0..exponent {
                int *= 10u32;
            }
            0i64
        } else {
            -exponent
        };
        while scale > dscale && (&int % 10u32) == BigInt::from(0u32) {
            int /= 10u32;
            scale -= 1;
        }
        while scale < dscale {
            int *= 10u32;
            scale += 1;
        }
        Ok(bigdecimal::BigDecimal::new(int, scale))
    }
}

#[cfg(feature = "chrono")]
mod binary_chrono {
    use super::*;
    use crate::exact::chrono::epoch;
    use ::chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};

    impl PgBinary for NaiveDate {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::chrono::decode_date(bytes)
        }
    }

    impl PgBinary for NaiveTime {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::chrono::decode_time(bytes)
        }
    }

    impl PgBinary for NaiveDateTime {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::chrono::decode_datetime(bytes)
        }
    }

    impl PgBinary for DateTime<Utc> {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Ok(crate::exact::chrono::decode_datetime(bytes)?.and_utc())
        }
    }

    /// Each to the microsecond, what is past it cut off, as sqlx binds one.
    impl PgWrite for NaiveDate {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            i32::try_from((*self - epoch().date()).num_days())?.write_pg(ty, out)
        }
    }

    impl PgWrite for NaiveTime {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            (*self - NaiveTime::MIN).num_microseconds().ok_or("a time of day out of range")?.write_pg(ty, out)
        }
    }

    impl PgWrite for NaiveDateTime {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            (*self - epoch()).num_microseconds().ok_or("a timestamp past what Postgres holds")?.write_pg(ty, out)
        }
    }

    impl PgWrite for DateTime<Utc> {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            self.naive_utc().write_pg(ty, out)
        }
    }
}

#[cfg(feature = "_time")]
mod binary_time {
    use super::*;
    use crate::exact::time::epoch;
    use ::time::{Date, OffsetDateTime, PrimitiveDateTime, Time};

    impl PgBinary for Date {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::time::decode_date(bytes)
        }
    }

    impl PgBinary for Time {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::time::decode_time(bytes)
        }
    }

    impl PgBinary for PrimitiveDateTime {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::time::decode_datetime(bytes)
        }
    }

    impl PgBinary for OffsetDateTime {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Ok(crate::exact::time::decode_datetime(bytes)?.assume_utc())
        }
    }

    /// Each to the microsecond, what is past it cut off, as sqlx binds one.
    impl PgWrite for Date {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            i32::try_from((*self - epoch().date()).whole_days())?.write_pg(ty, out)
        }
    }

    impl PgWrite for Time {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            i64::try_from((*self - Time::MIDNIGHT).whole_microseconds())?.write_pg(ty, out)
        }
    }

    impl PgWrite for PrimitiveDateTime {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            i64::try_from((*self - epoch()).whole_microseconds())?.write_pg(ty, out)
        }
    }

    impl PgWrite for OffsetDateTime {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            i64::try_from((*self - epoch().assume_utc()).whole_microseconds())?.write_pg(ty, out)
        }
    }
}

#[cfg(any(feature = "ipnetwork", feature = "ipnet"))]
fn decode_pg_ip(bytes: &[u8]) -> Result<(std::net::IpAddr, u8), BoxDynError> {
    if bytes.len() < 4 {
        return Err("inet/cidr binary shorter than header".into());
    }
    let (family, bits, _is_cidr, len) = (bytes[0], bytes[1], bytes[2], bytes[3]);
    let rest = &bytes[4..];
    match (family, len) {
        (2, 4) => {
            let octets: [u8; 4] = rest.try_into().map_err(|_| "expected 4 IPv4 address bytes")?;
            Ok((std::net::IpAddr::V4(std::net::Ipv4Addr::from(octets)), bits))
        }
        (3, 16) => {
            let octets: [u8; 16] = rest.try_into().map_err(|_| "expected 16 IPv6 address bytes")?;
            Ok((std::net::IpAddr::V6(std::net::Ipv6Addr::from(octets)), bits))
        }
        _ => Err(format!("invalid inet/cidr header: family={family}, len={len}").into()),
    }
}

/// An address and its prefix's length. Postgres refuses a cidr with bits set past it.
#[cfg(any(feature = "ipnetwork", feature = "ipnet"))]
fn write_pg_ip(address: std::net::IpAddr, prefix: u8, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
    let (family, octets) = match address {
        std::net::IpAddr::V4(v4) => (2, v4.octets().to_vec()),
        std::net::IpAddr::V6(v6) => (3, v6.octets().to_vec()),
    };
    out.extend_from_slice(&[family, prefix, 0, octets.len() as u8]);
    out.extend_from_slice(&octets);
    Ok(())
}

/// ipnetwork's type, whose version is another on sqlx 0.8.
#[cfg(feature = "ipnetwork")]
macro_rules! ip_network {
    ($ty:ty) => {
        impl PgBinary for $ty {
            fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                let (address, prefix) = decode_pg_ip(bytes)?;
                Ok(<$ty>::new(address, prefix)?)
            }
        }

        impl PgWrite for $ty {
            fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                write_pg_ip(self.ip(), self.prefix(), out)
            }
        }
    };
}
#[cfg(feature = "ipnetwork")]
ip_network!(::ipnetwork::IpNetwork);
#[cfg(all(feature = "ipnetwork", feature = "sqlx_0_8"))]
ip_network!(crate::sqlx::types::ipnetwork::IpNetwork);

#[cfg(feature = "ipnet")]
impl PgBinary for ::ipnet::IpNet {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let (address, prefix) = decode_pg_ip(bytes)?;
        Ok(::ipnet::IpNet::new(address, prefix)?)
    }
}

#[cfg(feature = "ipnet")]
impl PgWrite for ::ipnet::IpNet {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        write_pg_ip(self.addr(), self.prefix_len(), out)
    }
}

#[cfg(feature = "mac_address")]
impl PgBinary for ::mac_address::MacAddress {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let octets: [u8; 6] = bytes.try_into().map_err(|_| format!("expected 6 bytes for macaddr, got {}", bytes.len()))?;
        Ok(::mac_address::MacAddress::new(octets))
    }
}

#[cfg(feature = "mac_address")]
impl PgWrite for ::mac_address::MacAddress {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.extend_from_slice(&self.bytes());
        Ok(())
    }
}

/// bit-vec's type, whose version is another on sqlx 0.8.
#[cfg(feature = "bit-vec")]
macro_rules! bit_vec {
    ($ty:ty) => {
        impl PgBinary for $ty {
            fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
                if bytes.len() < 4 {
                    return Err("bit string binary shorter than header".into());
                }
                let bit_len = i32::from_be_bytes(bytes[0..4].try_into()?) as usize;
                let mut bits = <$ty>::from_bytes(&bytes[4..]);
                if bits.len() < bit_len {
                    return Err(format!("bit string truncated: expected {bit_len} bits, got {}", bits.len()).into());
                }
                bits.truncate(bit_len);
                Ok(bits)
            }
        }

        impl PgWrite for $ty {
            fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
                out.extend_from_slice(&i32::try_from(self.len())?.to_be_bytes());
                out.extend_from_slice(&self.to_bytes());
                Ok(())
            }
        }
    };
}
#[cfg(feature = "bit-vec")]
bit_vec!(::bit_vec::BitVec);
#[cfg(all(feature = "bit-vec", feature = "sqlx_0_8"))]
bit_vec!(crate::sqlx::types::BitVec);

#[cfg(feature = "pgvector")]
impl PgBinary for crate::vector::PgVector {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        crate::vector::decode_vector_binary(bytes).map(crate::vector::PgVector)
    }
}

#[cfg(feature = "pgvector")]
impl PgBinary for crate::vector::PgHalfVector {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        crate::vector::decode_halfvec_binary(bytes).map(crate::vector::PgHalfVector)
    }
}

/// An `hstore`'s pairs: how many, then each key and its value after their lengths, -1 for a NULL.
fn read_hstore<M: FromIterator<(String, Option<String>)>>(bytes: &[u8]) -> Result<M, BoxDynError> {
    let (count, mut rest) = bytes.split_first_chunk().ok_or("hstore binary shorter than header")?;
    let text = |bytes: &[u8]| Ok::<_, BoxDynError>(std::str::from_utf8(bytes)?.to_owned());
    (0..u32::from_be_bytes(*count)).map(|_| {
        let key = text(next_with_len(&mut rest)?)?;
        if let Some(after) = rest.strip_prefix(&(-1i32).to_be_bytes()) {
            rest = after;
            return Ok((key, None));
        }
        Ok((key, Some(text(next_with_len(&mut rest)?)?)))
    }).collect()
}

impl PgBinary for std::collections::HashMap<String, Option<String>> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        read_hstore(bytes)
    }
}

impl PgWrite for std::collections::HashMap<String, Option<String>> {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.extend_from_slice(&u32::try_from(self.len())?.to_be_bytes());
        self.iter().try_for_each(|(key, value)| {
            write_with_len(key, PgType::OTHER, out)?;
            write_with_len(value, PgType::OTHER, out)
        })
    }
}

// --- Arrays inside binary records ----------------------------------------------------------------

/// Decodes a Postgres binary array with non-null elements into `Vec<T>`.
#[doc(hidden)]
pub struct PgBinaryArray<T>(pub Vec<T>);

/// Decodes a Postgres binary array with nullable elements into `Vec<Option<T>>`.
#[doc(hidden)]
pub struct PgBinaryOptArray<T>(pub Vec<Option<T>>);

/// A Postgres binary array's elements in order, and the length of each of its dimensions, none for an empty one.
pub(crate) fn decode_pg_array<T: PgBinary>(bytes: &[u8]) -> Result<(Vec<usize>, Vec<Option<T>>), BoxDynError> {
    if bytes.len() < 12 {
        return Err("Postgres binary array shorter than header".into());
    }
    let ndim = usize::try_from(i32::from_be_bytes(bytes[0..4].try_into()?))?;
    let elem_oid = u32::from_be_bytes(bytes[8..12].try_into()?);
    let mut pos = 12;
    let mut dimensions = Vec::new();
    let mut total = usize::from(ndim > 0);
    for _ in 0..ndim {
        let header = bytes.get(pos..pos + 8).ok_or("truncated Postgres binary array header")?;
        pos += 8;
        let lbound = i32::from_be_bytes(header[4..8].try_into()?);
        if lbound != 1 {
            return Err(format!("this array is numbered from {lbound}, which a Rust `Vec` has no place for: read it as text (`x::text`) to keep it").into());
        }
        dimensions.push(usize::try_from(i32::from_be_bytes(header[0..4].try_into()?))?);
        total = total.checked_mul(dimensions[dimensions.len() - 1]).ok_or("a Postgres binary array of too many elements")?;
    }
    let mut out = Vec::with_capacity(total.min((bytes.len() - pos) / 4));
    for _ in 0..total {
        let len = i32::from_be_bytes(bytes.get(pos..pos + 4).ok_or("truncated array element length")?.try_into()?);
        pos += 4;
        if len < 0 {
            out.push(None);
        } else {
            let len = len as usize;
            let slice = bytes.get(pos..pos + len).ok_or("truncated array element payload")?;
            pos += len;
            out.push(Some(T::decode_pg_binary(slice, elem_oid)?));
        }
    }
    Ok((dimensions, out))
}

fn decode_pg_array_elems<T: PgBinary>(bytes: &[u8]) -> Result<Vec<Option<T>>, BoxDynError> {
    let (dimensions, elements) = decode_pg_array(bytes)?;
    if dimensions.len() > 1 {
        return Err(format!("this array has {} dimensions, and is typed with one: set `allow_nested_arrays: true` in .reylo.yaml to read it, unless it holds JSON", dimensions.len()).into());
    }
    Ok(elements)
}

impl<T: PgBinary> PgBinary for PgBinaryArray<T> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let items = decode_pg_array_elems::<T>(bytes)?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(item.ok_or("unexpected NULL element in non-null Postgres array")?);
        }
        Ok(PgBinaryArray(out))
    }
}

impl<T: PgBinary> PgBinary for PgBinaryOptArray<T> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgBinaryOptArray(decode_pg_array_elems::<T>(bytes)?))
    }
}

// --- Ranges & Multiranges ------------------------------------------------------------------------

const RANGE_EMPTY: u8 = 0x01;
const RANGE_LB_INC: u8 = 0x02;
const RANGE_UB_INC: u8 = 0x04;
const RANGE_LB_INF: u8 = 0x08;
const RANGE_UB_INF: u8 = 0x10;

fn range_flags<T>(start: &Bound<T>, end: &Bound<T>) -> u8 {
    let flag = |bound: &Bound<T>, included, unbounded| match bound {
        Bound::Included(_) => included,
        Bound::Unbounded => unbounded,
        Bound::Excluded(_) => 0,
    };
    flag(start, RANGE_LB_INC, RANGE_LB_INF) | flag(end, RANGE_UB_INC, RANGE_UB_INF)
}

/// The next value of `rest`, after its length.
fn next_with_len<'b>(rest: &mut &'b [u8]) -> Result<&'b [u8], BoxDynError> {
    let (len, after) = rest.split_first_chunk().ok_or("a value shorter than its length")?;
    let (value, after) = after.split_at_checked(usize::try_from(i32::from_be_bytes(*len))?).ok_or("a value shorter than it says")?;
    *rest = after;
    Ok(value)
}

/// A range's bounds.
fn read_range<T: PgBinary>(bytes: &[u8]) -> Result<(Bound<T>, Bound<T>), BoxDynError> {
    let (&flags, mut rest) = bytes.split_first().ok_or("empty binary range")?;
    if flags & RANGE_EMPTY != 0 {
        return Err("an empty range has no representation in PgRange: read the column as text (`x::text`) to keep it".into());
    }
    let mut bound = |included, unbounded| {
        if flags & unbounded != 0 {
            return Ok::<_, BoxDynError>(Bound::Unbounded);
        }
        let value = T::decode_pg_binary(next_with_len(&mut rest)?, 0)?;
        Ok(if flags & included != 0 { Bound::Included(value) } else { Bound::Excluded(value) })
    };
    Ok((bound(RANGE_LB_INC, RANGE_LB_INF)?, bound(RANGE_UB_INC, RANGE_UB_INF)?))
}

/// A multirange, a list of ranges.
#[doc(hidden)]
pub struct PgMultirange<R>(pub Vec<R>);

impl<R: PgBinary> PgBinary for PgMultirange<R> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let (count, mut rest) = bytes.split_first_chunk().ok_or("a multirange shorter than its header")?;
        (0..u32::from_be_bytes(*count)).map(|_| R::decode_pg_binary(next_with_len(&mut rest)?, 0)).collect::<Result<_, _>>().map(PgMultirange)
    }
}

impl<R: PgWrite> PgWrite for PgMultirange<R> {
    fn write_pg(&self, _: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        out.extend_from_slice(&u32::try_from(self.0.len())?.to_be_bytes());
        self.0.iter().try_for_each(|range| write_with_len(range, PgType::OTHER, out))
    }
}

// --- Composite record binary decoder -------------------------------------------------------------

/// Sequential reader over Postgres's binary composite/record format: `u32` column count, then
/// `count` entries of `(u32 field_oid, i32 byte_len, [u8; byte_len])` where `byte_len == -1`
/// denotes SQL `NULL`. Works identically for named composites, table rows, domains over
/// composites, and anonymous `ROW(…)` records (even when fields are custom enums or extensions).
#[doc(hidden)]
pub struct PgBinaryRecord<'a> {
    bytes: &'a [u8],
    pos: usize,
    remaining: usize,
}

impl<'a> PgBinaryRecord<'a> {
    pub fn new(bytes: &'a [u8], expected: usize) -> Result<Self, BoxDynError> {
        if bytes.len() < 4 {
            return Err("composite record binary shorter than header".into());
        }
        let count = u32::from_be_bytes(bytes[0..4].try_into()?) as usize;
        if count != expected {
            return Err(format!("composite record has {count} fields, expected {expected}").into());
        }
        Ok(PgBinaryRecord { bytes, pos: 4, remaining: count })
    }

    fn next_raw(&mut self) -> Result<(u32, Option<&'a [u8]>), BoxDynError> {
        if self.remaining == 0 {
            return Err("no more fields in composite record".into());
        }
        self.remaining -= 1;
        let oid = u32::from_be_bytes(self.bytes.get(self.pos..self.pos + 4).ok_or("truncated record field oid")?.try_into()?);
        let len = i32::from_be_bytes(self.bytes.get(self.pos + 4..self.pos + 8).ok_or("truncated record field length")?.try_into()?);
        self.pos += 8;
        if len < 0 {
            Ok((oid, None))
        } else {
            let len = len as usize;
            let slice = self.bytes.get(self.pos..self.pos + len).ok_or("truncated record field payload")?;
            self.pos += len;
            Ok((oid, Some(slice)))
        }
    }

    pub fn next<T: PgBinary>(&mut self) -> Result<T, BoxDynError> {
        let (oid, payload) = self.next_raw()?;
        let bytes = payload.ok_or("unexpected NULL for non-null composite field")?;
        T::decode_pg_binary(bytes, oid)
    }

    pub fn next_opt<T: PgBinary>(&mut self) -> Result<Option<T>, BoxDynError> {
        let (oid, payload) = self.next_raw()?;
        match payload {
            Some(bytes) => Ok(Some(T::decode_pg_binary(bytes, oid)?)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg_types::{PgCube, PgInterval, PgPath, PgPoint, PgRange};

    fn written(value: &impl PgWrite) -> Vec<u8> {
        let mut out = Vec::new();
        value.write_pg(PgType::array(1007, 23), &mut out).unwrap();
        out
    }

    /// Each as Postgres 18 writes it (`int4send`, `cube_send`, …), read back as the same value.
    #[test]
    fn a_value_is_written_as_it_is_read() {
        fn both<T: PgBinary + PgWrite + PartialEq + std::fmt::Debug>(value: T, hex: &str) {
            assert_eq!(written(&value), from_hex(hex), "{value:?}");
            assert_eq!(T::decode_pg_binary(&from_hex(hex), 0).unwrap(), value);
        }
        both(-2i32, "fffffffe");
        both(PgInterval { months: 1, days: -2, microseconds: 3 }, "0000000000000003fffffffe00000001");
        both(PgPath { closed: true, points: vec![PgPoint { x: 1.0, y: -0.0 }] }, "01000000013ff00000000000008000000000000000");
        both(PgCube::Point(1.0), "800000013ff0000000000000");
        both(PgCube::ZeroVolume(vec![1.0, 2.0]), "800000023ff00000000000004000000000000000");
        both(PgCube::OneDimensionInterval(1.0, 2.0), "000000013ff00000000000004000000000000000");
        both(PgCube::MultiDimension(vec![vec![1.0, 2.0], vec![2.0, 1.0]]), "000000023ff0000000000000400000000000000040000000000000003ff0000000000000");
        // `'{10,null}'::int4[]`, and an empty one, whose header stops at its element's type.
        assert_eq!(written(&vec![Some(10), None]), from_hex("00000001000000010000001700000002000000010000000400" .to_owned().as_str()).into_iter().chain(from_hex("00000affffffff")).collect::<Vec<_>>());
        assert_eq!(written(&Vec::<i32>::new()), from_hex("000000000000000000000017"));
        assert_eq!(written(&PgMultirange(vec![PgRange { start: Bound::Included(1), end: Bound::Excluded(5) }])), from_hex("00000001000000110200000004000000010000000400000005"));
        assert!(PgCube::MultiDimension(vec![vec![1.0]]).write_pg(PgType::OTHER, &mut Vec::new()).is_err());
    }

    #[cfg(all(feature = "rust_decimal", feature = "bigdecimal"))]
    #[test]
    fn a_decimal_is_written_as_postgres_writes_it() {
        use std::str::FromStr;
        // `select numeric_send(x)`: the count of digits, the weight, the sign and the scale, then the digits.
        for (text, hex) in [
            ("0", "0000000000000000"),
            ("0.00", "0000000000000002"),
            ("1.50", "00020000000000020001 1388"),
            ("-1.50", "00020000400000020001 1388"),
            ("120000", "0001000100000000000c"),
            ("0.0001", "0001ffff000000040001"),
            ("0.00001", "0001fffe0000000503e8"),
            ("12345678901234567890.123456789", "00080004000000090001 0929 1a85 0001 09291a8504d2162e2328"),
        ] {
            if text.len() < 12 {
                let bytes = from_hex(&hex.replace(' ', ""));
                assert_eq!(written(&::rust_decimal::Decimal::from_str(text).unwrap()), bytes, "{text}");
                assert_eq!(written(&::bigdecimal::BigDecimal::from_str(text).unwrap()), bytes, "{text}");
            }
            let decimal = ::rust_decimal::Decimal::from_str(text).unwrap();
            let read = ::rust_decimal::Decimal::decode_pg_binary(&written(&decimal), 0).unwrap();
            assert_eq!((read, read.scale()), (decimal, decimal.scale()), "{text}");
            let decimal = ::bigdecimal::BigDecimal::from_str(text).unwrap();
            assert_eq!(::bigdecimal::BigDecimal::decode_pg_binary(&written(&decimal), 0).unwrap(), decimal, "{text}");
        }
        for text in ["1e9223372036854775807", "1e-9223372036854775807"] {
            let past = ::bigdecimal::BigDecimal::from_str(text).unwrap();
            assert!(past.write_pg(PgType::of(1700), &mut Vec::new()).unwrap_err().to_string().contains("more digits than a Postgres numeric holds"), "{text}");
        }
        let large = ::bigdecimal::BigDecimal::from_str("1e400").unwrap();
        assert_eq!(::bigdecimal::BigDecimal::decode_pg_binary(&written(&large), 0).unwrap(), large);
    }

    fn from_hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn range_matches_postgres_18_binary_and_round_trips() {
        let bytes = from_hex("0200000004000000010000000400000005");
        let range = PgRange::<i32>::decode_pg_binary(&bytes, 0).unwrap();
        assert_eq!(range, PgRange { start: Bound::Included(1), end: Bound::Excluded(5) });
        assert_eq!(written(&range), bytes);
        #[cfg(feature = "_sqlx")]
        {
            let mut buf = crate::sqlx::postgres::PgArgumentBuffer::default();
            let _ = encode_pg_range(&crate::sqlx::postgres::types::PgRange { start: range.start, end: range.end }, &mut buf).unwrap();
            assert_eq!(&buf[..], &bytes[..]);
        }
    }

    /// The feature of serde_json's that Reylo turns on for it.
    #[test]
    fn a_float_inside_json_reads_exactly() {
        for value in [f64::MAX, f64::MIN_POSITIVE, 1e-45, 0.1 + 0.2, 1.2345678901234567e19] {
            assert_eq!(serde_json::from_str::<f64>(&value.to_string()).unwrap(), value);
        }
    }

    #[cfg(feature = "bigdecimal")]
    #[test]
    fn a_big_decimal_keeps_the_zeros_postgres_shows() {
        let numeric = |weight: i16, sign: u16, scale: u16, digits: &[u16]| {
            let header = [digits.len() as u16, weight as u16, sign, scale];
            let bytes: Vec<u8> = header.iter().chain(digits).flat_map(|field| field.to_be_bytes()).collect();
            ::bigdecimal::BigDecimal::decode_pg_binary(&bytes, 0).map(|value| value.to_plain_string()).map_err(|e| e.to_string())
        };
        assert_eq!(numeric(0, 0, 2, &[1, 5000]).unwrap(), "1.50");
        assert_eq!(numeric(-1, 0x4000, 2, &[1000]).unwrap(), "-0.10");
        assert_eq!(numeric(1, 0, 0, &[12]).unwrap(), "120000");
        assert!(numeric(0, 0xD000, 0, &[]).unwrap_err().starts_with("Infinity is no Rust decimal"));
    }

    #[test]
    fn empty_range_is_refused_rather_than_becoming_unbounded() {
        assert!(PgRange::<i32>::decode_pg_binary(&[RANGE_EMPTY], 0).is_err());
        let unbounded = PgRange::<i32>::decode_pg_binary(&[RANGE_LB_INF | RANGE_UB_INF], 0).unwrap();
        assert_eq!(unbounded, PgRange { start: Bound::Unbounded, end: Bound::Unbounded });
    }

    #[test]
    fn binary_record_decodes_required_optional_and_jsonb_fields() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&3u32.to_be_bytes());
        // field 0: int4 = 42
        buf.extend_from_slice(&23u32.to_be_bytes());
        buf.extend_from_slice(&4i32.to_be_bytes());
        buf.extend_from_slice(&42i32.to_be_bytes());
        // field 1: text = NULL
        buf.extend_from_slice(&25u32.to_be_bytes());
        buf.extend_from_slice(&(-1i32).to_be_bytes());
        // field 2: domain over jsonb (custom OID 99999), version 1 + `{"k":1}`
        buf.extend_from_slice(&99999u32.to_be_bytes());
        let jb = b"\x01{\"k\":1}";
        buf.extend_from_slice(&(jb.len() as i32).to_be_bytes());
        buf.extend_from_slice(jb);

        let mut rec = PgBinaryRecord::new(&buf, 3).unwrap();
        assert_eq!(rec.next::<i32>().unwrap(), 42);
        assert_eq!(rec.next_opt::<String>().unwrap(), None);
        assert_eq!(rec.next::<serde_json::Value>().unwrap(), serde_json::json!({"k": 1}));
    }

    #[test]
    fn binary_array_rejects_multidimensional_and_non_1_lower_bounds() {
        // Empty array (ndim = 0)
        let mut empty = Vec::new();
        empty.extend_from_slice(&0i32.to_be_bytes());
        empty.extend_from_slice(&0i32.to_be_bytes());
        empty.extend_from_slice(&23u32.to_be_bytes());
        assert_eq!(PgBinaryOptArray::<i32>::decode_pg_binary(&empty, 1007).unwrap().0, vec![]);

        // Valid 1D 1-based array: [10, NULL]
        let mut ok = Vec::new();
        ok.extend_from_slice(&1i32.to_be_bytes());
        ok.extend_from_slice(&1i32.to_be_bytes());
        ok.extend_from_slice(&23u32.to_be_bytes());
        ok.extend_from_slice(&2i32.to_be_bytes());
        ok.extend_from_slice(&1i32.to_be_bytes());
        ok.extend_from_slice(&4i32.to_be_bytes());
        ok.extend_from_slice(&10i32.to_be_bytes());
        ok.extend_from_slice(&(-1i32).to_be_bytes());
        assert_eq!(PgBinaryOptArray::<i32>::decode_pg_binary(&ok, 1007).unwrap().0, vec![Some(10), None]);

        // 2D array (ndim = 2) rejected
        let mut two_d = Vec::new();
        two_d.extend_from_slice(&2i32.to_be_bytes());
        two_d.extend_from_slice(&0i32.to_be_bytes());
        two_d.extend_from_slice(&23u32.to_be_bytes());
        two_d.extend_from_slice(&1i32.to_be_bytes());
        two_d.extend_from_slice(&1i32.to_be_bytes());
        two_d.extend_from_slice(&1i32.to_be_bytes());
        two_d.extend_from_slice(&1i32.to_be_bytes());
        two_d.extend_from_slice(&4i32.to_be_bytes());
        two_d.extend_from_slice(&1i32.to_be_bytes());
        assert!(PgBinaryOptArray::<i32>::decode_pg_binary(&two_d, 1007).is_err());

        // Non-1 lower bound (lbound = 2) rejected
        let mut shifted = ok.clone();
        shifted[16..20].copy_from_slice(&2i32.to_be_bytes());
        assert!(PgBinaryOptArray::<i32>::decode_pg_binary(&shifted, 1007).is_err());
    }
}

#[cfg(all(test, feature = "_sqlx"))]
mod name_tests {
    use super::on_sqlx::same_name;

    #[test]
    fn a_type_is_found_by_its_name_however_postgres_prints_it() {
        for (found, name) in [("users", "public.users"), ("\"user\"", "public.user"), ("\"ResourceKind\"", "public.\"ResourceKind\""), ("s1.\"order\"", "s1.order"), ("public.mood", "public.mood"), ("\"a.b\"", "s.\"a.b\""), ("\"a\"\"b\"", "s.\"a\"\"b\"")] {
            assert!(same_name(found, name), "{found} is {name}");
        }
        for (found, name) in [("ers", "public.users"), ("s2.\"order\"", "s1.order"), ("s2.things", "s1.things"), ("\"User\"", "public.user")] {
            assert!(!same_name(found, name), "{found} is not {name}");
        }
    }
}
