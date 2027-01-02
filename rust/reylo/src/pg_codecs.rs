//! Binary and text codecs for Postgres built-in and extension types that sqlx does not map
//! directly: `"char"`, `xml`, `refcursor`, `jsonpath`, `macaddr8`, `pg_lsn`, `tid`, `xid`, `cid`,
//! `xid8`, `reg*`, `pg_snapshot`/`txid_snapshot`, `int2vector`, `oidvector`, `tsvector`,
//! `tsquery`, `ltxtquery`, PostGIS `geometry`/`geography`, and pgvector `sparsevec`.

use crate::pg_binary::{PgBinary, PgType, PgWrite};
use crate::BoxError as BoxDynError;
use std::fmt::Write as _;

/// sqlx's traits of a codec read and written here, for the queries that run on it: of the type of the id
/// `$ty_is`, whose array has `$array`, or of the extension's type of that name. sqlx reads some results in
/// their text form, which `$text` does; one with none is only bound.
#[cfg(feature = "_sqlx")]
macro_rules! on_sqlx {
    ([$($generic:tt)*] $ty:ty, $ty_is:expr, $array:expr, |$text:ident| $read:expr) => {
        $crate::pg_codecs::on_sqlx!([$($generic)*] $ty, $ty_is, $array);
        const _: () = {
            use crate::sqlx::postgres::{PgValueFormat, PgValueRef, Postgres};
            impl<'r, $($generic)*> crate::sqlx::Decode<'r, Postgres> for $ty {
                fn decode(value: PgValueRef<'r>) -> Result<Self, crate::BoxError> {
                    match value.format() {
                        PgValueFormat::Binary => Self::decode_pg_binary(value.as_bytes()?, 0),
                        PgValueFormat::Text => {
                            let $text = value.as_str()?;
                            $read
                        }
                    }
                }
            }
        };
    };
    ([$($generic:tt)*] $ty:ty, $ty_is:expr, $array:expr) => {
        const _: () = {
            use crate::pg_binary::unwrap_domain;
            use crate::pg_codecs::Named;
            use crate::sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, PgTypeKind, Postgres};
            use crate::sqlx::{encode::IsNull, Encode, Type};

            impl<$($generic)*> Type<Postgres> for $ty {
                fn type_info() -> PgTypeInfo {
                    Named::one(&$ty_is)
                }
                fn compatible(ty: &PgTypeInfo) -> bool {
                    Named::is(&$ty_is, unwrap_domain(ty))
                }
            }
            impl<$($generic)*> PgHasArrayType for $ty {
                fn array_type_info() -> PgTypeInfo {
                    Named::array(&$ty_is, $array)
                }
                fn array_compatible(ty: &PgTypeInfo) -> bool {
                    let ty = unwrap_domain(ty);
                    Named::is_array(&$ty_is, $array, ty) || matches!(ty.kind(), PgTypeKind::Array(of) if <Self as Type<Postgres>>::compatible(of))
                }
            }
            impl<$($generic)*> Encode<'_, Postgres> for $ty {
                fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, crate::BoxError> {
                    self.write_pg(PgType::OTHER, buf).map(|()| IsNull::No)
                }
            }
        };
    };
    ($($codec:tt)*) => {
        $crate::pg_codecs::on_sqlx!([] $($codec)*);
    };
}
#[cfg(not(feature = "_sqlx"))]
macro_rules! on_sqlx {
    ($($codec:tt)*) => {};
}
#[cfg_attr(not(feature = "_sqlx"), allow(unused_imports))]
pub(crate) use on_sqlx;

/// How sqlx knows a type: a built-in one by its id, an extension's by its name.
#[cfg(feature = "_sqlx")]
mod named {
    use crate::sqlx::postgres::{types::Oid, PgTypeInfo};
    use crate::sqlx::TypeInfo;

    pub trait Named: Copy {
        fn one(&self) -> PgTypeInfo;
        fn is(&self, ty: &PgTypeInfo) -> bool;
        fn array(&self, array: Self) -> PgTypeInfo;
        fn is_array(&self, array: Self, ty: &PgTypeInfo) -> bool;
    }

    impl Named for u32 {
        fn one(&self) -> PgTypeInfo {
            PgTypeInfo::with_oid(Oid(*self))
        }
        fn is(&self, ty: &PgTypeInfo) -> bool {
            ty.oid() == Some(Oid(*self))
        }
        fn array(&self, array: u32) -> PgTypeInfo {
            array.one()
        }
        fn is_array(&self, array: u32, ty: &PgTypeInfo) -> bool {
            array.is(ty)
        }
    }

    impl Named for &'static str {
        fn one(&self) -> PgTypeInfo {
            PgTypeInfo::with_name(self)
        }
        fn is(&self, ty: &PgTypeInfo) -> bool {
            let found = ty.name();
            found == *self || found.rsplit('.').next().map(|s| s.trim_matches('"')) == Some(*self)
        }
        fn array(&self, _: &'static str) -> PgTypeInfo {
            PgTypeInfo::array_of(self)
        }
        fn is_array(&self, array: &'static str, ty: &PgTypeInfo) -> bool {
            let found = ty.name();
            found == array || found.ends_with(&format!(".{array}")) || found == format!("{self}[]")
        }
    }
}
#[cfg(feature = "_sqlx")]
pub(crate) use named::Named;

// --- citext (extension) --------------------------------------------------------------------------

/// Postgres `citext` extension type, as `String` (handles `citext`, `citext[]`, and domains over
/// `citext` where `String`/`TEXT[]` fails Postgres's array or composite OID check).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgCiText(pub String);

impl PgBinary for PgCiText {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgCiText(std::str::from_utf8(bytes)?.to_owned()))
    }
}

on_sqlx!(PgCiText, "citext", "_citext", |text| Ok(PgCiText(text.to_owned())));

impl PgWrite for PgCiText {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(self.0.as_bytes());
        Ok(())
    }
}

// --- pg_catalog."char" (OID 18 / 1002) -----------------------------------------------------------

/// Postgres's single-byte internal `"char"` (OID 18), as a UTF-8 `String`.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgChar(pub String);

impl PgBinary for PgChar {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        if bytes.is_empty() {
            return Ok(PgChar(String::new()));
        }
        if bytes.len() != 1 {
            return Err(format!("expected 1 byte for \"char\", got {}", bytes.len()).into());
        }
        if bytes[0] == 0 {
            return Ok(PgChar(String::new()));
        }
        Ok(PgChar(std::str::from_utf8(bytes)?.to_owned()))
    }
}

on_sqlx!(PgChar, 18, 1002, |text| Ok(PgChar(text.to_owned())));

impl PgWrite for PgChar {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        let bytes = self.0.as_bytes();
        match bytes.len() {
            0 => buf.push(0),
            1 => buf.push(bytes[0]),
            n => return Err(format!("pg_catalog.\"char\" holds 1 byte, got {n} bytes ({:?})", self.0).into()),
        }
        Ok(())
    }
}

// --- xml (OID 142 / 143) & refcursor (OID 1790 / 2201) -------------------------------------------

/// Postgres `xml` (OID 142), binary format is UTF-8 bytes.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgXml(pub String);

impl PgBinary for PgXml {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgXml(std::str::from_utf8(bytes)?.to_owned()))
    }
}

on_sqlx!(PgXml, 142, 143, |text| Ok(PgXml(text.to_owned())));

impl PgWrite for PgXml {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(self.0.as_bytes());
        Ok(())
    }
}

/// Postgres `refcursor` (OID 1790), binary format is UTF-8 cursor name.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgRefCursor(pub String);

impl PgBinary for PgRefCursor {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgRefCursor(std::str::from_utf8(bytes)?.to_owned()))
    }
}

on_sqlx!(PgRefCursor, 1790, 2201, |text| Ok(PgRefCursor(text.to_owned())));

impl PgWrite for PgRefCursor {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(self.0.as_bytes());
        Ok(())
    }
}

// --- jsonpath (OID 4072 / 4073) & ltxtquery (extension) ------------------------------------------

fn decode_versioned_utf8(bytes: &[u8], what: &str) -> Result<String, BoxDynError> {
    let (&ver, rest) = bytes.split_first().ok_or_else(|| format!("empty binary {what}"))?;
    if ver != 1 {
        return Err(format!("unsupported {what} binary version {ver}").into());
    }
    Ok(std::str::from_utf8(rest)?.to_owned())
}

/// Postgres `jsonpath` (OID 4072), binary format is version `1u8` followed by UTF-8 text.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgJsonPath(pub String);

impl PgBinary for PgJsonPath {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgJsonPath(decode_versioned_utf8(bytes, "jsonpath")?))
    }
}

on_sqlx!(PgJsonPath, 4072, 4073, |text| Ok(PgJsonPath(text.to_owned())));

impl PgWrite for PgJsonPath {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.push(1);
        buf.extend_from_slice(self.0.as_bytes());
        Ok(())
    }
}

/// Postgres `ltree` extension's `ltxtquery`, binary format is version `1u8` followed by UTF-8 text.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgLtxtQuery(pub String);

impl PgBinary for PgLtxtQuery {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgLtxtQuery(decode_versioned_utf8(bytes, "ltxtquery")?))
    }
}

on_sqlx!(PgLtxtQuery, "ltxtquery", "_ltxtquery", |text| Ok(PgLtxtQuery(text.to_owned())));

impl PgWrite for PgLtxtQuery {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.push(1);
        buf.extend_from_slice(self.0.as_bytes());
        Ok(())
    }
}

// --- macaddr8 (OID 774 / 775) --------------------------------------------------------------------

/// Postgres `macaddr8` (OID 774): 8 raw bytes formatted as `"xx:xx:xx:xx:xx:xx:xx:xx"`.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgMacAddr8(pub String);

fn format_macaddr8(bytes: &[u8]) -> Result<String, BoxDynError> {
    let b: [u8; 8] = bytes.try_into().map_err(|_| format!("expected 8 bytes for macaddr8, got {}", bytes.len()))?;
    Ok(format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]))
}

fn parse_macaddr8(text: &str) -> Result<[u8; 8], BoxDynError> {
    if !text.is_ascii() {
        return Err(format!("{text:?} is no macaddr8").into());
    }
    let hex: String = text.trim().chars().filter(|c| !matches!(c, ':' | '-' | '.')).collect();
    let bytes = match hex.len() {
        16 => {
            let mut out = [0u8; 8];
            for i in 0..8 {
                out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| format!("{text:?} is no macaddr8"))?;
            }
            out
        }
        // Postgres expands a 6-byte EUI-48 MAC address into EUI-64 by inserting FF:FE in the middle.
        12 => {
            let mut six = [0u8; 6];
            for i in 0..6 {
                six[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| format!("{text:?} is no macaddr8"))?;
            }
            [six[0], six[1], six[2], 0xff, 0xfe, six[3], six[4], six[5]]
        }
        _ => return Err(format!("{text:?} is no macaddr8").into()),
    };
    Ok(bytes)
}

impl PgBinary for PgMacAddr8 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgMacAddr8(format_macaddr8(bytes)?))
    }
}

on_sqlx!(PgMacAddr8, 774, 775, |text| Ok(PgMacAddr8(text.to_owned())));

impl PgWrite for PgMacAddr8 {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(&parse_macaddr8(&self.0)?);
        Ok(())
    }
}

// --- pg_lsn (OID 3220 / 3221) --------------------------------------------------------------------

/// Postgres `pg_lsn` (OID 3220): big-endian `u64` formatted as `"{hi:X}/{lo:X}"`.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgLsn(pub String);

fn format_lsn(bytes: &[u8]) -> Result<String, BoxDynError> {
    let raw = u64::from_be_bytes(bytes.try_into().map_err(|_| format!("expected 8 bytes for pg_lsn, got {}", bytes.len()))?);
    Ok(format!("{:X}/{:X}", raw >> 32, raw & 0xffff_ffff))
}

fn parse_lsn(text: &str) -> Result<u64, BoxDynError> {
    let (hi, lo) = text.trim().split_once('/').ok_or_else(|| format!("{text:?} is no pg_lsn"))?;
    let hi = u32::from_str_radix(hi, 16).map_err(|_| format!("{text:?} is no pg_lsn"))?;
    let lo = u32::from_str_radix(lo, 16).map_err(|_| format!("{text:?} is no pg_lsn"))?;
    Ok((u64::from(hi) << 32) | u64::from(lo))
}

impl PgBinary for PgLsn {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgLsn(format_lsn(bytes)?))
    }
}

on_sqlx!(PgLsn, 3220, 3221, |text| Ok(PgLsn(text.to_owned())));

impl PgWrite for PgLsn {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(&parse_lsn(&self.0)?.to_be_bytes());
        Ok(())
    }
}

// --- tid (OID 27 / 1010) -------------------------------------------------------------------------

/// Postgres `tid` (OID 27): `u32` block + `u16` offset formatted as `"({block},{offset})"`.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgTid(pub String);

fn format_tid(bytes: &[u8]) -> Result<String, BoxDynError> {
    if bytes.len() != 6 {
        return Err(format!("expected 6 bytes for tid, got {}", bytes.len()).into());
    }
    let block = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let offset = u16::from_be_bytes([bytes[4], bytes[5]]);
    Ok(format!("({block},{offset})"))
}

fn parse_tid(text: &str) -> Result<(u32, u16), BoxDynError> {
    let inner = text.trim().strip_prefix('(').and_then(|s| s.strip_suffix(')')).ok_or_else(|| format!("{text:?} is no tid"))?;
    let (block, offset) = inner.split_once(',').ok_or_else(|| format!("{text:?} is no tid"))?;
    let block = block.trim().parse::<u32>().map_err(|_| format!("{text:?} is no tid"))?;
    let offset = offset.trim().parse::<u16>().map_err(|_| format!("{text:?} is no tid"))?;
    Ok((block, offset))
}

impl PgBinary for PgTid {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgTid(format_tid(bytes)?))
    }
}

on_sqlx!(PgTid, 27, 1010, |text| Ok(PgTid(text.to_owned())));

impl PgWrite for PgTid {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        let (block, offset) = parse_tid(&self.0)?;
        buf.extend_from_slice(&block.to_be_bytes());
        buf.extend_from_slice(&offset.to_be_bytes());
        Ok(())
    }
}

// --- xid (28/1011), cid (29/1012), xid8 (5069/271), reg* -----------------------------------------

/// Postgres 32-bit unsigned transaction/command ID (`xid` 28/1011, `cid` 29/1012).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgU32<const OID: u32, const ARR_OID: u32>(pub u32);

impl<const OID: u32, const ARR_OID: u32> PgBinary for PgU32<OID, ARR_OID> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgU32(u32::from_be_bytes(bytes.try_into()?)))
    }
}

on_sqlx!([const OID: u32, const ARR_OID: u32] PgU32<OID, ARR_OID>, OID, ARR_OID, |text| Ok(PgU32(text.parse()?)));

impl<const OID: u32, const ARR_OID: u32> PgWrite for PgU32<OID, ARR_OID> {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(&self.0.to_be_bytes());
        Ok(())
    }
}

/// Postgres `xid8` (OID 5069 / `_xid8` 271): 64-bit unsigned transaction ID.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgXid8(pub u64);

impl PgBinary for PgXid8 {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgXid8(u64::from_be_bytes(bytes.try_into()?)))
    }
}

on_sqlx!(PgXid8, 5069, 271, |text| Ok(PgXid8(text.parse()?)));

impl PgWrite for PgXid8 {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(&self.0.to_be_bytes());
        Ok(())
    }
}

// --- pg_snapshot (5038/5039) & txid_snapshot (2970/2949) -----------------------------------------

/// Postgres `pg_snapshot` (5038/5039) and `txid_snapshot` (2970/2949): `"{xmin}:{xmax}:{xip,...}"`.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgSnapshot<const OID: u32, const ARR_OID: u32>(pub String);

fn format_snapshot(bytes: &[u8]) -> Result<String, BoxDynError> {
    if bytes.len() < 20 {
        return Err(format!("snapshot binary shorter than header ({} bytes)", bytes.len()).into());
    }
    let nxip = u32::from_be_bytes(bytes[0..4].try_into()?) as usize;
    let xmin = u64::from_be_bytes(bytes[4..12].try_into()?);
    let xmax = u64::from_be_bytes(bytes[12..20].try_into()?);
    if bytes.len() != 20 + nxip * 8 {
        return Err(format!("snapshot binary length mismatch: expected {}, got {}", 20 + nxip * 8, bytes.len()).into());
    }
    let mut out = format!("{xmin}:{xmax}:");
    for i in 0..nxip {
        if i > 0 {
            out.push(',');
        }
        let xip = u64::from_be_bytes(bytes[20 + i * 8..28 + i * 8].try_into()?);
        let _ = write!(out, "{xip}");
    }
    Ok(out)
}

fn parse_snapshot(text: &str) -> Result<(u64, u64, Vec<u64>), BoxDynError> {
    let mut parts = text.trim().splitn(3, ':');
    let xmin = parts.next().ok_or_else(|| format!("{text:?} is no snapshot"))?.parse::<u64>().map_err(|_| format!("{text:?} is no snapshot"))?;
    let xmax = parts.next().ok_or_else(|| format!("{text:?} is no snapshot"))?.parse::<u64>().map_err(|_| format!("{text:?} is no snapshot"))?;
    let rest = parts.next().ok_or_else(|| format!("{text:?} is no snapshot"))?;
    let xips = if rest.is_empty() {
        Vec::new()
    } else {
        rest.split(',').map(|s| s.parse::<u64>().map_err(|_| format!("{text:?} is no snapshot"))).collect::<Result<Vec<_>, _>>()?
    };
    Ok((xmin, xmax, xips))
}

impl<const OID: u32, const ARR_OID: u32> PgBinary for PgSnapshot<OID, ARR_OID> {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgSnapshot(format_snapshot(bytes)?))
    }
}

on_sqlx!([const OID: u32, const ARR_OID: u32] PgSnapshot<OID, ARR_OID>, OID, ARR_OID, |text| Ok(PgSnapshot(text.to_owned())));

impl<const OID: u32, const ARR_OID: u32> PgWrite for PgSnapshot<OID, ARR_OID> {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        let (xmin, xmax, xips) = parse_snapshot(&self.0)?;
        let nxip = u32::try_from(xips.len()).map_err(|_| "too many snapshot xips")?;
        buf.extend_from_slice(&nxip.to_be_bytes());
        buf.extend_from_slice(&xmin.to_be_bytes());
        buf.extend_from_slice(&xmax.to_be_bytes());
        for xip in xips {
            buf.extend_from_slice(&xip.to_be_bytes());
        }
        Ok(())
    }
}

// --- int2vector (OID 22 / 1006) & oidvector (OID 30 / 1013) --------------------------------------

fn decode_pg_1d_vector<T>(bytes: &[u8], width: usize, read: impl Fn(&[u8]) -> T) -> Result<Vec<T>, BoxDynError> {
    if bytes.len() < 12 {
        return Err("vector binary shorter than header".into());
    }
    let ndim = i32::from_be_bytes(bytes[0..4].try_into()?);
    if ndim == 0 {
        return Ok(Vec::new());
    }
    if ndim != 1 || bytes.len() < 20 {
        return Err(format!("expected 1D vector, got ndim={ndim}").into());
    }
    let len = usize::try_from(i32::from_be_bytes(bytes[12..16].try_into()?))?;
    let mut pos = 20;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        let item_len = i32::from_be_bytes(bytes.get(pos..pos + 4).ok_or("truncated vector element")?.try_into()?);
        pos += 4;
        if item_len as usize != width {
            return Err(format!("expected {width}-byte vector element, got {item_len}").into());
        }
        let slice = bytes.get(pos..pos + width).ok_or("truncated vector payload")?;
        out.push(read(slice));
        pos += width;
    }
    Ok(out)
}

fn encode_pg_1d_vector<T>(values: &[T], type_name: &str, elem_oid: u32, width: usize, buf: &mut Vec<u8>, write: impl Fn(&T, &mut Vec<u8>)) -> Result<(), BoxDynError> {
    if values.is_empty() {
        // PostgreSQL's `int2vectorrecv` / `oidvectorrecv` call `array_recv`, which returns a
        // 0-D empty array whenever `nitems == 0`, and then reject `ARR_NDIM != 1`. No binary
        // payload can represent an empty `int2vector` or `oidvector`.
        return Err(format!("PostgreSQL's binary {type_name} receiver rejects empty vectors: pass an empty value as a text cast (as `:param::text::{type_name}`)").into());
    }
    let len = i32::try_from(values.len()).map_err(|_| "vector too large")?;
    buf.extend_from_slice(&1i32.to_be_bytes());
    buf.extend_from_slice(&0i32.to_be_bytes());
    buf.extend_from_slice(&elem_oid.to_be_bytes());
    buf.extend_from_slice(&len.to_be_bytes());
    // int2vector and oidvector are 0-indexed in Postgres.
    buf.extend_from_slice(&0i32.to_be_bytes());
    for v in values {
        buf.extend_from_slice(&(width as i32).to_be_bytes());
        write(v, buf);
    }
    Ok(())
}

/// Postgres `int2vector` (OID 22 / `_int2vector` 1006).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgInt2Vector(pub Vec<i16>);

impl PgBinary for PgInt2Vector {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgInt2Vector(decode_pg_1d_vector(bytes, 2, |b| i16::from_be_bytes([b[0], b[1]]))?))
    }
}

on_sqlx!(PgInt2Vector, 22, 1006, |text| Ok(PgInt2Vector(text.split_whitespace().map(|s| s.parse::<i16>()).collect::<Result<Vec<_>, _>>()?)));

impl PgWrite for PgInt2Vector {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        encode_pg_1d_vector(&self.0, "int2vector", 21, 2, buf, |v, b| b.extend_from_slice(&v.to_be_bytes()))
    }
}

/// Postgres `oidvector` (OID 30 / `_oidvector` 1013), as plain ids.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgIdVector(pub Vec<u32>);

impl PgBinary for PgIdVector {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgIdVector(decode_pg_1d_vector(bytes, 4, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))?))
    }
}

impl PgWrite for PgIdVector {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        encode_pg_1d_vector(&self.0, "oidvector", 26, 4, buf, |v, b| b.extend_from_slice(&v.to_be_bytes()))
    }
}

/// The types sqlx reads as an `Oid` of its own: any `reg*` alias, and an `oidvector`.
#[cfg(feature = "_sqlx")]
mod oids {
    use super::*;
    use crate::sqlx::postgres::types::Oid;

    /// Any Postgres `reg*` OID alias (`regclass`, `regtype`, `regproc`, …) by its built-in OIDs.
    #[doc(hidden)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PgRegOid<const OID: u32, const ARR_OID: u32>(pub Oid);

    impl<const OID: u32, const ARR_OID: u32> PgBinary for PgRegOid<OID, ARR_OID> {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Ok(PgRegOid(Oid(u32::from_be_bytes(bytes.try_into()?))))
        }
    }

    on_sqlx!([const OID: u32, const ARR_OID: u32] PgRegOid<OID, ARR_OID>, OID, ARR_OID, |text| Ok(PgRegOid(Oid(text.parse()?))));

    impl<const OID: u32, const ARR_OID: u32> PgWrite for PgRegOid<OID, ARR_OID> {
        fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
            buf.extend_from_slice(&self.0 .0.to_be_bytes());
            Ok(())
        }
    }

    /// Postgres `regdatabase` (Postgres 18+), looked up by name.
    #[doc(hidden)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PgRegDatabase(pub Oid);

    impl PgBinary for PgRegDatabase {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Ok(PgRegDatabase(Oid(u32::from_be_bytes(bytes.try_into()?))))
        }
    }

    on_sqlx!(PgRegDatabase, "regdatabase", "_regdatabase", |text| Ok(PgRegDatabase(Oid(text.parse()?))));

    impl PgWrite for PgRegDatabase {
        fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
            buf.extend_from_slice(&self.0 .0.to_be_bytes());
            Ok(())
        }
    }

    /// Postgres `oidvector` (OID 30 / `_oidvector` 1013).
    #[doc(hidden)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PgOidVector(pub Vec<Oid>);

    impl PgBinary for PgOidVector {
        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            Ok(PgOidVector(decode_pg_1d_vector(bytes, 4, |b| Oid(u32::from_be_bytes([b[0], b[1], b[2], b[3]])))?))
        }
    }

    on_sqlx!(PgOidVector, 30, 1013, |text| Ok(PgOidVector(text.split_whitespace().map(|s| s.parse::<u32>().map(Oid)).collect::<Result<Vec<_>, _>>()?)));

    impl PgWrite for PgOidVector {
        fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
            encode_pg_1d_vector(&self.0, "oidvector", 26, 4, buf, |v, b| b.extend_from_slice(&v.0.to_be_bytes()))
        }
    }
}
#[cfg(feature = "_sqlx")]
pub use oids::{PgOidVector, PgRegDatabase, PgRegOid};

// --- tsvector (OID 3614 / 3643) ------------------------------------------------------------------

/// Postgres `tsvector` (OID 3614 / `_tsvector` 3643), formatted as Postgres's own text form.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgTsVector(pub String);

fn push_ts_quoted(out: &mut String, lexeme: &str) {
    out.push('\'');
    for c in lexeme.chars() {
        if c == '\'' {
            out.push_str("''");
        } else if c == '\\' {
            out.push_str("\\\\");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
}

fn decode_tsvector_binary(bytes: &[u8]) -> Result<String, BoxDynError> {
    if bytes.len() < 4 {
        return Err("tsvector binary shorter than header".into());
    }
    let count = u32::from_be_bytes(bytes[0..4].try_into()?) as usize;
    let mut pos = 4;
    let mut out = String::new();
    for i in 0..count {
        if i > 0 {
            out.push(' ');
        }
        let nul = bytes[pos..].iter().position(|&b| b == 0).ok_or("unterminated tsvector lexeme")?;
        let lexeme = std::str::from_utf8(&bytes[pos..pos + nul])?;
        pos += nul + 1;
        push_ts_quoted(&mut out, lexeme);
        let npos = u16::from_be_bytes(bytes.get(pos..pos + 2).ok_or("truncated tsvector position count")?.try_into()?) as usize;
        pos += 2;
        if npos > 0 {
            out.push(':');
            for j in 0..npos {
                if j > 0 {
                    out.push(',');
                }
                let entry = u16::from_be_bytes(bytes.get(pos..pos + 2).ok_or("truncated tsvector position")?.try_into()?);
                pos += 2;
                let weight = (entry >> 14) & 0x3;
                let p = entry & 0x3fff;
                let _ = write!(out, "{p}");
                match weight {
                    3 => out.push('A'),
                    2 => out.push('B'),
                    1 => out.push('C'),
                    _ => {}
                }
            }
        }
    }
    Ok(out)
}

fn parse_ts_lexeme(s: &str, pos: &mut usize) -> Result<String, BoxDynError> {
    let bytes = s.as_bytes();
    if bytes.get(*pos) == Some(&b'\'') {
        *pos += 1;
        let mut out = String::new();
        while *pos < bytes.len() {
            let ch = s[*pos..].chars().next().unwrap();
            *pos += ch.len_utf8();
            if ch == '\'' {
                if bytes.get(*pos) == Some(&b'\'') {
                    out.push('\'');
                    *pos += 1;
                } else {
                    return Ok(out);
                }
            } else if ch == '\\' {
                let next = s[*pos..].chars().next().ok_or("unterminated escape in lexeme")?;
                *pos += next.len_utf8();
                out.push(next);
            } else {
                out.push(ch);
            }
        }
        return Err("unterminated quoted lexeme".into());
    }
    let start = *pos;
    let mut out = String::new();
    while *pos < bytes.len() {
        let ch = s[*pos..].chars().next().unwrap();
        if ch.is_whitespace() || ch == ':' || ch == '\'' {
            break;
        }
        *pos += ch.len_utf8();
        if ch == '\\' {
            let next = s[*pos..].chars().next().ok_or("unterminated escape in lexeme")?;
            *pos += next.len_utf8();
            out.push(next);
        } else {
            out.push(ch);
        }
    }
    if *pos == start {
        return Err(format!("expected lexeme at byte {start}").into());
    }
    Ok(out)
}

fn encode_tsvector_binary(text: &str, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
    let mut entries: Vec<(String, Vec<u16>)> = Vec::new();
    let bytes = text.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let lexeme = parse_ts_lexeme(text, &mut pos)?;
        let mut positions = Vec::new();
        if bytes.get(pos) == Some(&b':') {
            pos += 1;
            loop {
                let start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                if pos == start {
                    return Err(format!("expected position after ':' in tsvector {text:?}").into());
                }
                let p: u16 = text[start..pos].parse::<u16>()?.min(16383);
                if p == 0 {
                    return Err("tsvector position must be >= 1".into());
                }
                let weight: u16 = match bytes.get(pos).map(|b| b.to_ascii_uppercase()) {
                    Some(b'A') => {
                        pos += 1;
                        3
                    }
                    Some(b'B') => {
                        pos += 1;
                        2
                    }
                    Some(b'C') => {
                        pos += 1;
                        1
                    }
                    Some(b'D') => {
                        pos += 1;
                        0
                    }
                    _ => 0,
                };
                positions.push((weight << 14) | p);
                if bytes.get(pos) == Some(&b',') {
                    pos += 1;
                } else {
                    break;
                }
            }
        }
        entries.push((lexeme, positions));
    }
    // Postgres requires lexemes ordered by length-then-memcmp or unique sorted; `tsvectorrecv`
    // sorts & deduplicates, and sorting by bytes keeps deterministic wire output.
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut merged: Vec<(String, Vec<u16>)> = Vec::with_capacity(entries.len());
    for (lex, mut poss) in entries {
        if let Some(last) = merged.last_mut().filter(|l| l.0 == lex) {
            last.1.append(&mut poss);
        } else {
            merged.push((lex, poss));
        }
    }
    buf.extend_from_slice(&(merged.len() as u32).to_be_bytes());
    for (lex, mut poss) in merged {
        if lex.contains('\0') {
            return Err("tsvector lexeme cannot contain NUL".into());
        }
        buf.extend_from_slice(lex.as_bytes());
        buf.push(0);
        // Postgres keeps the highest weight (A=3 > B=2 > C=1 > D=0) when a lexeme lists the same
        // position more than once (e.g. `'word:1B,1A'::tsvector` -> `'word':1A`).
        poss.sort_by_key(|e| (e & 0x3fff, std::cmp::Reverse(e >> 14)));
        poss.dedup_by_key(|e| *e & 0x3fff);
        buf.extend_from_slice(&(u16::try_from(poss.len())?).to_be_bytes());
        for p in poss {
            buf.extend_from_slice(&p.to_be_bytes());
        }
    }
    Ok(())
}

impl PgBinary for PgTsVector {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgTsVector(decode_tsvector_binary(bytes)?))
    }
}

on_sqlx!(PgTsVector, 3614, 3643, |text| Ok(PgTsVector(text.to_owned())));

impl PgWrite for PgTsVector {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        encode_tsvector_binary(&self.0, buf)?;
        Ok(())
    }
}

// --- tsquery (OID 3615 / 3645) -------------------------------------------------------------------

/// Postgres `tsquery` (OID 3615 / `_tsquery` 3645), formatted as Postgres's own infix text form.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgTsQuery(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
enum TsNode {
    Val { text: String, weight: u8, prefix: bool },
    Not(Box<TsNode>),
    And(Box<TsNode>, Box<TsNode>),
    Or(Box<TsNode>, Box<TsNode>),
    Phrase(Box<TsNode>, Box<TsNode>, u16),
}

impl TsNode {
    fn prec(&self) -> u8 {
        match self {
            TsNode::Val { .. } => 5,
            TsNode::Not(_) => 4,
            TsNode::Phrase(..) => 3,
            TsNode::And(..) => 2,
            TsNode::Or(..) => 1,
        }
    }

    fn fmt_into(&self, out: &mut String, parent_prec: u8, is_right: bool) {
        let p = self.prec();
        let need_parens = p < parent_prec || (is_right && p == parent_prec && matches!(self, TsNode::Phrase(..)));
        if need_parens {
            out.push('(');
        }
        match self {
            TsNode::Val { text, weight, prefix } => {
                push_ts_quoted(out, text);
                if *weight != 0 || *prefix {
                    out.push(':');
                    if *prefix {
                        out.push('*');
                    }
                    if weight & 0x08 != 0 {
                        out.push('A');
                    }
                    if weight & 0x04 != 0 {
                        out.push('B');
                    }
                    if weight & 0x02 != 0 {
                        out.push('C');
                    }
                    if weight & 0x01 != 0 {
                        out.push('D');
                    }
                }
            }
            TsNode::Not(inner) => {
                out.push('!');
                inner.fmt_into(out, 4, false);
            }
            TsNode::And(l, r) => {
                l.fmt_into(out, 2, false);
                out.push_str(" & ");
                r.fmt_into(out, 2, true);
            }
            TsNode::Or(l, r) => {
                l.fmt_into(out, 1, false);
                out.push_str(" | ");
                r.fmt_into(out, 1, true);
            }
            TsNode::Phrase(l, r, dist) => {
                l.fmt_into(out, 3, false);
                if *dist == 1 {
                    out.push_str(" <-> ");
                } else {
                    let _ = write!(out, " <{dist}> ");
                }
                r.fmt_into(out, 3, true);
            }
        }
        if need_parens {
            out.push(')');
        }
    }

    fn count(&self) -> usize {
        match self {
            TsNode::Val { .. } => 1,
            TsNode::Not(c) => 1 + c.count(),
            TsNode::And(l, r) | TsNode::Or(l, r) | TsNode::Phrase(l, r, _) => 1 + l.count() + r.count(),
        }
    }

    /// Postgres `tsquerysend`/`tsqueryrecv` prefix order: operator, then RIGHT child, then LEFT child.
    fn write_binary(&self, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        match self {
            TsNode::Val { text, weight, prefix } => {
                if text.contains('\0') {
                    return Err("tsquery lexeme cannot contain NUL".into());
                }
                buf.push(1); // QI_VAL
                buf.push(*weight);
                buf.push(u8::from(*prefix));
                buf.extend_from_slice(text.as_bytes());
                buf.push(0);
            }
            TsNode::Not(child) => {
                buf.push(2); // QI_OPR
                buf.push(1); // OP_NOT
                child.write_binary(buf)?;
            }
            TsNode::And(left, right) => {
                buf.push(2);
                buf.push(2); // OP_AND
                right.write_binary(buf)?;
                left.write_binary(buf)?;
            }
            TsNode::Or(left, right) => {
                buf.push(2);
                buf.push(3); // OP_OR
                right.write_binary(buf)?;
                left.write_binary(buf)?;
            }
            TsNode::Phrase(left, right, dist) => {
                buf.push(2);
                buf.push(4); // OP_PHRASE
                buf.extend_from_slice(&dist.to_be_bytes());
                right.write_binary(buf)?;
                left.write_binary(buf)?;
            }
        }
        Ok(())
    }
}

fn read_tsquery_node(bytes: &[u8], pos: &mut usize, remaining: &mut usize) -> Result<TsNode, BoxDynError> {
    if *remaining == 0 {
        return Err("truncated tsquery item stream".into());
    }
    *remaining -= 1;
    let kind = *bytes.get(*pos).ok_or("truncated tsquery item type")?;
    *pos += 1;
    match kind {
        1 => {
            let weight = *bytes.get(*pos).ok_or("truncated tsquery weight")?;
            let prefix = *bytes.get(*pos + 1).ok_or("truncated tsquery prefix")? != 0;
            *pos += 2;
            let nul = bytes[*pos..].iter().position(|&b| b == 0).ok_or("unterminated tsquery lexeme")?;
            let text = std::str::from_utf8(&bytes[*pos..*pos + nul])?.to_owned();
            *pos += nul + 1;
            Ok(TsNode::Val { text, weight, prefix })
        }
        2 => {
            let oper = *bytes.get(*pos).ok_or("truncated tsquery operator")?;
            *pos += 1;
            match oper {
                1 => Ok(TsNode::Not(Box::new(read_tsquery_node(bytes, pos, remaining)?))),
                2 => {
                    // Postgres stores RIGHT child first, then LEFT child.
                    let right = read_tsquery_node(bytes, pos, remaining)?;
                    let left = read_tsquery_node(bytes, pos, remaining)?;
                    Ok(TsNode::And(Box::new(left), Box::new(right)))
                }
                3 => {
                    let right = read_tsquery_node(bytes, pos, remaining)?;
                    let left = read_tsquery_node(bytes, pos, remaining)?;
                    Ok(TsNode::Or(Box::new(left), Box::new(right)))
                }
                4 => {
                    let dist = u16::from_be_bytes(bytes.get(*pos..*pos + 2).ok_or("truncated tsquery phrase distance")?.try_into()?);
                    *pos += 2;
                    let right = read_tsquery_node(bytes, pos, remaining)?;
                    let left = read_tsquery_node(bytes, pos, remaining)?;
                    Ok(TsNode::Phrase(Box::new(left), Box::new(right), dist))
                }
                other => Err(format!("unknown tsquery operator {other}").into()),
            }
        }
        other => Err(format!("unknown tsquery item type {other}").into()),
    }
}

fn decode_tsquery_binary(bytes: &[u8]) -> Result<String, BoxDynError> {
    if bytes.len() < 4 {
        return Err("tsquery binary shorter than header".into());
    }
    let count = u32::from_be_bytes(bytes[0..4].try_into()?) as usize;
    if count == 0 {
        return Ok(String::new());
    }
    let mut pos = 4;
    let mut remaining = count;
    let root = read_tsquery_node(bytes, &mut pos, &mut remaining)?;
    if remaining != 0 {
        return Err(format!("trailing {remaining} items in tsquery binary").into());
    }
    let mut out = String::new();
    root.fmt_into(&mut out, 0, false);
    Ok(out)
}

struct TsQueryParser<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> TsQueryParser<'a> {
    fn skip_ws(&mut self) {
        let b = self.s.as_bytes();
        while self.pos < b.len() && b[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s.as_bytes().get(self.pos).copied()
    }

    fn parse_or(&mut self) -> Result<TsNode, BoxDynError> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some(b'|') {
            self.pos += 1;
            let rhs = self.parse_and()?;
            lhs = TsNode::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<TsNode, BoxDynError> {
        let mut lhs = self.parse_phrase()?;
        while self.peek() == Some(b'&') {
            self.pos += 1;
            let rhs = self.parse_phrase()?;
            lhs = TsNode::And(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_phrase(&mut self) -> Result<TsNode, BoxDynError> {
        let mut lhs = self.parse_unary()?;
        while self.peek() == Some(b'<') {
            self.pos += 1;
            let b = self.s.as_bytes();
            let dist = if b.get(self.pos) == Some(&b'-') {
                self.pos += 1;
                1u16
            } else {
                let start = self.pos;
                while self.pos < b.len() && b[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                self.s[start..self.pos].parse::<u16>().map_err(|_| format!("invalid phrase distance in tsquery {:?}", self.s))?
            };
            if b.get(self.pos) != Some(&b'>') {
                return Err(format!("expected '>' in phrase operator in tsquery {:?}", self.s).into());
            }
            self.pos += 1;
            let rhs = self.parse_unary()?;
            lhs = TsNode::Phrase(Box::new(lhs), Box::new(rhs), dist);
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<TsNode, BoxDynError> {
        if self.peek() == Some(b'!') {
            self.pos += 1;
            return Ok(TsNode::Not(Box::new(self.parse_unary()?)));
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<TsNode, BoxDynError> {
        match self.peek() {
            Some(b'(') => {
                self.pos += 1;
                let inner = self.parse_or()?;
                if self.peek() != Some(b')') {
                    return Err(format!("missing ')' in tsquery {:?}", self.s).into());
                }
                self.pos += 1;
                Ok(inner)
            }
            Some(_) => {
                let text = self.parse_val_lexeme()?;
                let mut weight = 0u8;
                let mut prefix = false;
                let b = self.s.as_bytes();
                if b.get(self.pos) == Some(&b':') {
                    self.pos += 1;
                    while self.pos < b.len() {
                        match b[self.pos].to_ascii_uppercase() {
                            b'A' => weight |= 0x08,
                            b'B' => weight |= 0x04,
                            b'C' => weight |= 0x02,
                            b'D' => weight |= 0x01,
                            b'*' => prefix = true,
                            _ => break,
                        }
                        self.pos += 1;
                    }
                }
                Ok(TsNode::Val { text, weight, prefix })
            }
            None => Err(format!("unexpected end of tsquery {:?}", self.s).into()),
        }
    }

    fn parse_val_lexeme(&mut self) -> Result<String, BoxDynError> {
        let b = self.s.as_bytes();
        if b.get(self.pos) == Some(&b'\'') {
            return parse_ts_lexeme(self.s, &mut self.pos);
        }
        let start = self.pos;
        let mut out = String::new();
        while self.pos < b.len() {
            let ch = self.s[self.pos..].chars().next().unwrap();
            if ch.is_whitespace() || matches!(ch, '&' | '|' | '!' | '(' | ')' | '<' | '>' | ':' | '\'') {
                break;
            }
            self.pos += ch.len_utf8();
            if ch == '\\' {
                let next = self.s[self.pos..].chars().next().ok_or("unterminated escape in tsquery")?;
                self.pos += next.len_utf8();
                out.push(next);
            } else {
                out.push(ch);
            }
        }
        if self.pos == start {
            return Err(format!("expected lexeme in tsquery {:?}", self.s).into());
        }
        Ok(out)
    }
}

fn encode_tsquery_binary(text: &str, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
    if text.trim().is_empty() {
        buf.extend_from_slice(&0u32.to_be_bytes());
        return Ok(());
    }
    let mut parser = TsQueryParser { s: text, pos: 0 };
    let root = parser.parse_or()?;
    if parser.peek().is_some() {
        return Err(format!("unexpected trailing text in tsquery {text:?}").into());
    }
    buf.extend_from_slice(&(u32::try_from(root.count())?).to_be_bytes());
    root.write_binary(buf)
}

impl PgBinary for PgTsQuery {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgTsQuery(decode_tsquery_binary(bytes)?))
    }
}

on_sqlx!(PgTsQuery, 3615, 3645, |text| Ok(PgTsQuery(text.to_owned())));

impl PgWrite for PgTsQuery {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        encode_tsquery_binary(&self.0, buf)?;
        Ok(())
    }
}

// --- PostGIS geometry & geography ----------------------------------------------------------------

#[cfg(feature = "_sqlx")]
fn decode_hex_ewkb(text: &str) -> Result<Vec<u8>, BoxDynError> {
    let hex = text.trim().strip_prefix("\\x").unwrap_or(text.trim());
    if hex.len() % 2 != 0 {
        return Err("invalid hex EWKB length".into());
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        out.push(u8::from_str_radix(&hex[i..i + 2], 16)?);
    }
    Ok(out)
}

/// PostGIS `geometry` as raw lossless EWKB bytes.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgGeometry(pub Vec<u8>);

impl PgBinary for PgGeometry {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgGeometry(bytes.to_vec()))
    }
}

on_sqlx!(PgGeometry, "geometry", "_geometry", |text| Ok(PgGeometry(decode_hex_ewkb(text)?)));

impl PgWrite for PgGeometry {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(&self.0);
        Ok(())
    }
}

/// PostGIS `geography` as raw lossless EWKB bytes.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgGeography(pub Vec<u8>);

impl PgBinary for PgGeography {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgGeography(bytes.to_vec()))
    }
}

on_sqlx!(PgGeography, "geography", "_geography", |text| Ok(PgGeography(decode_hex_ewkb(text)?)));

impl PgWrite for PgGeography {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        buf.extend_from_slice(&self.0);
        Ok(())
    }
}

// --- pgvector sparsevec --------------------------------------------------------------------------

/// pgvector's `sparsevec`, formatted as Postgres's own `"{1:1.5,3:2.5}/5"` text (1-based indices).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgSparseVec(pub String);

fn decode_sparsevec_binary(bytes: &[u8]) -> Result<String, BoxDynError> {
    if bytes.len() < 12 {
        return Err("sparsevec binary shorter than header".into());
    }
    let dim = i32::from_be_bytes(bytes[0..4].try_into()?);
    let nnz = usize::try_from(i32::from_be_bytes(bytes[4..8].try_into()?))?;
    let expected = 12 + nnz * 8;
    if bytes.len() != expected {
        return Err(format!("sparsevec binary length mismatch: expected {expected}, got {}", bytes.len()).into());
    }
    let idx_start = 12;
    let val_start = 12 + nnz * 4;
    let mut out = String::from("{");
    for i in 0..nnz {
        if i > 0 {
            out.push(',');
        }
        let idx = i32::from_be_bytes(bytes[idx_start + i * 4..idx_start + (i + 1) * 4].try_into()?);
        let val = f32::from_be_bytes(bytes[val_start + i * 4..val_start + (i + 1) * 4].try_into()?);
        // Binary indices are 0-based; text indices are 1-based.
        let _ = write!(out, "{}:{val}", i64::from(idx) + 1);
    }
    let _ = write!(out, "}}/{dim}");
    Ok(out)
}

fn encode_sparsevec_binary(text: &str, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
    let (body, dim_str) = text.trim().split_once('/').ok_or_else(|| format!("{text:?} is no sparsevec"))?;
    let dim = dim_str.trim().parse::<i32>().map_err(|_| format!("{text:?} is no sparsevec"))?;
    let inner = body.trim().strip_prefix('{').and_then(|s| s.strip_suffix('}')).ok_or_else(|| format!("{text:?} is no sparsevec"))?.trim();
    let mut pairs: Vec<(i32, f32)> = Vec::new();
    if !inner.is_empty() {
        for part in inner.split(',') {
            let (k, v) = part.split_once(':').ok_or_else(|| format!("{text:?} is no sparsevec"))?;
            let idx_1 = k.trim().parse::<i32>().map_err(|_| format!("{text:?} is no sparsevec"))?;
            if idx_1 < 1 || idx_1 > dim {
                return Err(format!("sparsevec index {idx_1} out of 1..={dim}").into());
            }
            let val = v.trim().parse::<f32>().map_err(|_| format!("{text:?} is no sparsevec"))?;
            if !val.is_finite() {
                return Err(format!("{val} is no sparsevec value").into());
            }
            if val != 0.0 {
                pairs.push((idx_1 - 1, val));
            }
        }
    }
    pairs.sort_by_key(|(i, _)| *i);
    buf.extend_from_slice(&dim.to_be_bytes());
    buf.extend_from_slice(&(i32::try_from(pairs.len())?).to_be_bytes());
    buf.extend_from_slice(&0i32.to_be_bytes());
    for (i, _) in &pairs {
        buf.extend_from_slice(&i.to_be_bytes());
    }
    for (_, v) in &pairs {
        buf.extend_from_slice(&v.to_be_bytes());
    }
    Ok(())
}

impl PgBinary for PgSparseVec {
    fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
        Ok(PgSparseVec(decode_sparsevec_binary(bytes)?))
    }
}

on_sqlx!(PgSparseVec, "sparsevec", "_sparsevec", |text| Ok(PgSparseVec(text.to_owned())));

impl PgWrite for PgSparseVec {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        encode_sparsevec_binary(&self.0, buf)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn tsvector_matches_postgres_18_binary() {
        let bytes = from_hex("000000036361740000010003666174000002c002800472617400000200010005");
        let text = decode_tsvector_binary(&bytes).unwrap();
        assert_eq!(text, "'cat':3 'fat':2A,4B 'rat':1,5");
        let mut buf = Vec::new();
        encode_tsvector_binary(&text, &mut buf).unwrap();
        assert_eq!(&buf[..], &bytes[..]);
        assert_eq!(decode_tsvector_binary(&from_hex("00000000")).unwrap(), "");
        // Duplicate positions keep the highest weight (A > B > C > D), matching Postgres.
        let mut dedup_buf = Vec::new();
        encode_tsvector_binary("word:1B,1A,2D,2C", &mut dedup_buf).unwrap();
        assert_eq!(&dedup_buf[..], &from_hex("00000001776f7264000002c0014002")[..]);
        assert_eq!(decode_tsvector_binary(&dedup_buf).unwrap(), "'word':1A,2C");
    }

    #[test]
    fn tsquery_matches_postgres_18_binary() {
        for (hex, expected) in [
            ("000000030202010000646f670001000063617400", "'cat' & 'dog'"),
            ("0000000302040002010000646f670001000063617400", "'cat' <2> 'dog'"),
            ("000000040203010c01646f6700020101000063617400", "!'cat' | 'dog':*AB"),
            ("0000000702020204000101000064000100006300020301000062000100006100", "('a' | 'b') & 'c' <-> 'd'"),
            ("00000000", ""),
        ] {
            let bytes = from_hex(hex);
            let text = decode_tsquery_binary(&bytes).unwrap();
            assert_eq!(text, expected, "decode {hex}");
            let mut buf = Vec::new();
            encode_tsquery_binary(&text, &mut buf).unwrap();
            assert_eq!(&buf[..], &bytes[..], "round-trip {expected}");
        }
    }

    #[test]
    fn scalar_and_vector_codecs_match_postgres_18_binary() {
        assert_eq!(PgMacAddr8::decode_pg_binary(&from_hex("08002b0102030405"), 774).unwrap().0, "08:00:2b:01:02:03:04:05");
        assert_eq!(parse_macaddr8("08:00:2b:01:02:03").unwrap(), [0x08, 0x00, 0x2b, 0xff, 0xfe, 0x01, 0x02, 0x03]);
        assert!(parse_macaddr8("éééééééé").is_err());
        assert!(parse_macaddr8("éééééé").is_err());
        assert_eq!(PgLsn::decode_pg_binary(&from_hex("00000016b374d848"), 3220).unwrap().0, "16/B374D848");
        assert_eq!(parse_lsn("16/B374D848").unwrap(), 0x0000_0016_b374_d848);
        assert_eq!(PgTid::decode_pg_binary(&from_hex("0000000c0022"), 27).unwrap().0, "(12,34)");
        assert_eq!(parse_tid("(12,34)").unwrap(), (12, 34));
        assert_eq!(PgSnapshot::<5038, 5039>::decode_pg_binary(&from_hex("00000003000000000000000a0000000000000014000000000000000a000000000000000e000000000000000f"), 5038).unwrap().0, "10:20:10,14,15");
        assert_eq!(PgInt2Vector::decode_pg_binary(&from_hex("0000000100000000000000150000000300000000000000020001000000020002000000020003"), 22).unwrap().0, vec![1, 2, 3]);
        assert_eq!(PgIdVector::decode_pg_binary(&from_hex("00000001000000000000001a000000020000000000000004000000170000000400000019"), 30).unwrap().0, vec![23, 25]);
        assert_eq!(PgInt2Vector::decode_pg_binary(&from_hex("0000000100000000000000150000000000000000"), 22).unwrap().0, Vec::<i16>::new());
        assert_eq!(PgIdVector::decode_pg_binary(&from_hex("00000001000000000000001a0000000000000000"), 30).unwrap().0, Vec::<u32>::new());
        let mut empty_vec_buf = Vec::new();
        assert!(PgInt2Vector(vec![]).write_pg(PgType::OTHER, &mut empty_vec_buf).is_err());
        assert!(PgIdVector(vec![]).write_pg(PgType::OTHER, &mut empty_vec_buf).is_err());
        assert_eq!(PgJsonPath::decode_pg_binary(&from_hex("01242e2261222e226222"), 4072).unwrap().0, r#"$."a"."b""#);
        assert_eq!(PgXml::decode_pg_binary(&from_hex("3c612f3e"), 142).unwrap().0, "<a/>");
        assert_eq!(PgChar::decode_pg_binary(&from_hex("72"), 18).unwrap().0, "r");

        let mut buf = Vec::new();
        encode_sparsevec_binary("{1:1.5,3:-2.5}/5", &mut buf).unwrap();
        assert_eq!(decode_sparsevec_binary(&buf).unwrap(), "{1:1.5,3:-2.5}/5");
    }
}
