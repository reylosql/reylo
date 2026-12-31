//! Composable Postgres binary decoding and encoding for ranges, multiranges, and composite
//! records (including domains, custom types, and anonymous `ROW(…)` values) on both sqlx 0.8
//! and sqlx 0.9.

use crate::row_order::PgFields;
use crate::sqlx::encode::IsNull;
use crate::sqlx::error::BoxDynError;
use crate::sqlx::postgres::types::{Oid, PgBox, PgCircle, PgCube, PgHstore, PgInterval, PgLQuery, PgLSeg, PgLTree, PgLine, PgMoney, PgPath, PgPoint, PgPolygon, PgRange};
use crate::sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, PgTypeKind, PgValueFormat, PgValueRef, Postgres};
use crate::sqlx::{Decode, Encode, Type, TypeInfo};
use std::collections::BTreeMap;
use std::ops::Bound;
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

fn same_name(found: &str, name: &str) -> bool {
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

/// Decodes a Postgres value directly from its binary wire payload (without needing sqlx to
/// construct a `PgValueRef`), used inside composite records, ranges, multiranges and arrays.
#[doc(hidden)]
pub trait PgBinary: Sized {
    /// A row value's fields, or those of the one an array holds, which are read by name where the value's type
    /// is known (`crate::row_order`).
    const FIELDS: Option<&'static PgFields> = None;

    fn decode_pg_binary(bytes: &[u8], oid: u32) -> Result<Self, BoxDynError>;
}

// --- Primitive & std PgBinary impls --------------------------------------------------------------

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

impl PgBinary for Oid {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(Oid(u32::from_be_bytes(bytes.try_into()?)))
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

// --- sqlx built-in Postgres types ----------------------------------------------------------------

fn read_be_f64(bytes: &[u8], at: usize) -> Result<f64, BoxDynError> {
    Ok(f64::from_be_bytes(bytes.get(at..at + 8).ok_or("truncated float8")?.try_into()?))
}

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

impl PgBinary for PgHstore {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        if bytes.len() < 4 {
            return Err("hstore binary shorter than header".into());
        }
        let count = u32::from_be_bytes(bytes[0..4].try_into()?) as usize;
        let mut pos = 4;
        let mut map = BTreeMap::new();
        for _ in 0..count {
            let klen = usize::try_from(i32::from_be_bytes(bytes.get(pos..pos + 4).ok_or("truncated hstore key len")?.try_into()?))?;
            pos += 4;
            let key = std::str::from_utf8(bytes.get(pos..pos + klen).ok_or("truncated hstore key")?)?.to_owned();
            pos += klen;
            let vlen = i32::from_be_bytes(bytes.get(pos..pos + 4).ok_or("truncated hstore value len")?.try_into()?);
            pos += 4;
            let val = if vlen < 0 {
                None
            } else {
                let vlen = vlen as usize;
                let s = std::str::from_utf8(bytes.get(pos..pos + vlen).ok_or("truncated hstore value")?)?.to_owned();
                pos += vlen;
                Some(s)
            };
            map.insert(key, val);
        }
        Ok(PgHstore(map))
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

impl PgBinary for PgCube {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        if bytes.len() < 4 {
            return Err("cube binary shorter than header".into());
        }
        const IS_POINT: u32 = 0x8000_0000;
        let packed = u32::from_be_bytes(bytes[0..4].try_into()?);
        let is_point = packed & IS_POINT != 0;
        let dims = (packed & !IS_POINT) as usize;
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

// --- Feature-gated PgBinary impls ----------------------------------------------------------------

#[cfg(feature = "uuid")]
impl PgBinary for ::uuid::Uuid {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(::uuid::Uuid::from_slice(bytes)?)
    }
}

#[cfg(feature = "rust_decimal")]
impl PgBinary for crate::sqlx::types::Decimal {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        crate::exact::decimal::binary(bytes)
    }
}

#[cfg(feature = "bigdecimal")]
impl PgBinary for crate::sqlx::types::BigDecimal {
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
    use crate::sqlx::postgres::types::PgTimeTz;
    use ::chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};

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

    impl PgBinary for PgTimeTz<NaiveTime, FixedOffset> {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::chrono::decode_timetz(bytes)
        }
    }
}

#[cfg(feature = "_time")]
mod binary_time {
    use super::*;
    use crate::sqlx::postgres::types::PgTimeTz;
    use ::time::{Date, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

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

    impl PgBinary for PgTimeTz<Time, UtcOffset> {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            crate::exact::time::decode_timetz(bytes)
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

#[cfg(feature = "ipnetwork")]
impl PgBinary for crate::sqlx::types::ipnetwork::IpNetwork {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let (addr, prefix) = decode_pg_ip(bytes)?;
        Ok(crate::sqlx::types::ipnetwork::IpNetwork::new(addr, prefix)?)
    }
}

#[cfg(feature = "ipnet")]
impl PgBinary for crate::sqlx::types::ipnet::IpNet {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let (addr, prefix) = decode_pg_ip(bytes)?;
        Ok(crate::sqlx::types::ipnet::IpNet::new(addr, prefix)?)
    }
}

#[cfg(feature = "mac_address")]
impl PgBinary for crate::sqlx::types::mac_address::MacAddress {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        let octets: [u8; 6] = bytes.try_into().map_err(|_| format!("expected 6 bytes for macaddr, got {}", bytes.len()))?;
        Ok(crate::sqlx::types::mac_address::MacAddress::new(octets))
    }
}

#[cfg(feature = "bit-vec")]
impl PgBinary for crate::sqlx::types::BitVec {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        if bytes.len() < 4 {
            return Err("bit string binary shorter than header".into());
        }
        let bit_len = i32::from_be_bytes(bytes[0..4].try_into()?) as usize;
        let mut bits = crate::sqlx::types::BitVec::from_bytes(&bytes[4..]);
        if bits.len() < bit_len {
            return Err(format!("bit string truncated: expected {bit_len} bits, got {}", bits.len()).into());
        }
        bits.truncate(bit_len);
        Ok(bits)
    }
}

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

/// Decodes a Postgres binary range into `PgRange<T>`. Refuses an empty range rather than silently
/// returning `Unbounded..Unbounded`.
#[doc(hidden)]
pub fn decode_pg_range<T: PgBinary>(bytes: &[u8]) -> Result<PgRange<T>, BoxDynError> {
    let (&flags, rest) = bytes.split_first().ok_or("empty binary range")?;
    if flags & RANGE_EMPTY != 0 {
        return Err("an empty range has no representation in sqlx's PgRange: read the column as text (`x::text`) to keep it".into());
    }
    let mut pos = 0;
    let start = if flags & RANGE_LB_INF != 0 {
        Bound::Unbounded
    } else {
        let len = usize::try_from(i32::from_be_bytes(rest.get(pos..pos + 4).ok_or("truncated range lower bound length")?.try_into()?))?;
        pos += 4;
        let slice = rest.get(pos..pos + len).ok_or("truncated range lower bound")?;
        pos += len;
        let v = T::decode_pg_binary(slice, 0)?;
        if flags & RANGE_LB_INC != 0 { Bound::Included(v) } else { Bound::Excluded(v) }
    };
    let end = if flags & RANGE_UB_INF != 0 {
        Bound::Unbounded
    } else {
        let len = usize::try_from(i32::from_be_bytes(rest.get(pos..pos + 4).ok_or("truncated range upper bound length")?.try_into()?))?;
        pos += 4;
        let slice = rest.get(pos..pos + len).ok_or("truncated range upper bound")?;
        let v = T::decode_pg_binary(slice, 0)?;
        if flags & RANGE_UB_INC != 0 { Bound::Included(v) } else { Bound::Excluded(v) }
    };
    Ok(PgRange { start, end })
}

/// Encodes `PgRange<T>` into Postgres's binary range format (works for both built-in and custom
/// range types, and supports subtype codec wrappers).
#[doc(hidden)]
pub fn encode_pg_range<'q, T: Encode<'q, Postgres>>(range: &PgRange<T>, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
    let mut flags = 0u8;
    flags |= match range.start {
        Bound::Included(_) => RANGE_LB_INC,
        Bound::Unbounded => RANGE_LB_INF,
        Bound::Excluded(_) => 0,
    };
    flags |= match range.end {
        Bound::Included(_) => RANGE_UB_INC,
        Bound::Unbounded => RANGE_UB_INF,
        Bound::Excluded(_) => 0,
    };
    buf.push(flags);
    if let Bound::Included(v) | Bound::Excluded(v) = &range.start {
        encode_pg_len_prefixed(v, buf)?;
    }
    if let Bound::Included(v) | Bound::Excluded(v) = &range.end {
        encode_pg_len_prefixed(v, buf)?;
    }
    Ok(IsNull::No)
}

impl<T: PgBinary> PgBinary for PgRange<T> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        decode_pg_range(bytes)
    }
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
        Ok(PgRangeCodec(decode_pg_range(bytes)?))
    }
}

impl<'r, T> Decode<'r, Postgres> for PgRangeCodec<T>
where
    T: PgBinary + Type<Postgres> + for<'a> Decode<'a, Postgres>,
{
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        match value.format() {
            PgValueFormat::Binary => Ok(PgRangeCodec(decode_pg_range(value.as_bytes()?)?)),
            PgValueFormat::Text => {
                if value.as_str()?.trim().eq_ignore_ascii_case("empty") {
                    return Err("an empty range has no representation in sqlx's PgRange: read the column as text (`x::text`) to keep it".into());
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

    fn from_hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn range_matches_postgres_18_binary_and_round_trips() {
        let bytes = from_hex("0200000004000000010000000400000005");
        let range = decode_pg_range::<i32>(&bytes).unwrap();
        assert_eq!(range, PgRange { start: Bound::Included(1), end: Bound::Excluded(5) });
        let mut buf = PgArgumentBuffer::default();
        let _ = encode_pg_range(&range, &mut buf).unwrap();
        assert_eq!(&buf[..], &bytes[..]);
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
        assert!(decode_pg_range::<i32>(&[RANGE_EMPTY]).is_err());
        let unbounded = decode_pg_range::<i32>(&[RANGE_LB_INF | RANGE_UB_INF]).unwrap();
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

#[cfg(test)]
mod name_tests {
    use super::same_name;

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
